//! Deterministic suppression and deduplication for `View::Casual` `progress_check` updates.
//!
//! Pure state-fingerprint and text-normalization invariants: suppresses exact/near-duplicate
//! progress updates, enforces an extended cooldown when worker state is unchanged, and caps
//! unchanged-state re-pings so long turns never spam repetitive baseline status lines.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::snapshot::TrajectorySnapshot;

/// Maximum number of extra progress pings allowed while the worker snapshot fingerprint is
/// completely unchanged.
pub(super) const MAX_UNCHANGED_PROGRESS_PINGS: u32 = 1;

/// Metadata recorded whenever a `progress_check` emits a user-visible progress update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EmittedProgress {
    pub(super) emitted_at: Instant,
    pub(super) tool_count: u64,
    pub(super) worker_fingerprint: u64,
    pub(super) normalized_text: String,
    pub(super) unchanged_pings: u32,
}

/// Computes the minimum quiet cooldown before running the next `progress_check` in a turn.
pub(super) fn next_check_cooldown(
    previous: Option<&EmittedProgress>,
    live_tool_count: u64,
    interval: Duration,
) -> Duration {
    match previous {
        None => interval,
        Some(emitted) if live_tool_count > emitted.tool_count => interval.saturating_mul(2),
        Some(_) => interval.saturating_mul(4),
    }
}

/// Deterministic 64-bit FNV-1a fingerprint of observable worker progress fields.
pub(super) fn worker_progress_fingerprint(snapshot: &TrajectorySnapshot) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    };
    mix(&snapshot.worker.tool_count.to_le_bytes());
    for item in &snapshot.worker.running_tools {
        mix(item.as_bytes());
    }
    for item in &snapshot.worker.recent_tools {
        mix(item.as_bytes());
    }
    for item in &snapshot.worker.edited_files {
        mix(item.as_bytes());
    }
    mix(snapshot.worker.git_status_short.as_bytes());
    if let Some(last) = snapshot.worker.in_flight_worker_commentary.last() {
        mix(last.as_bytes());
    }
    hash
}

/// Normalizes a progress update for deterministic duplicate detection (lowercase alnum tokens).
pub(super) fn normalize_progress_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            in_space = false;
        } else if !in_space {
            out.push(' ');
            in_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn tokens_overlap_high(a: &str, b: &str) -> bool {
    let left: HashSet<&str> = a.split_whitespace().collect();
    let right: HashSet<&str> = b.split_whitespace().collect();
    if left.len() < 4 || right.len() < 4 {
        return false;
    }
    let intersection = left.intersection(&right).count();
    let union = left.len() + right.len() - intersection;
    union > 0 && intersection * 5 >= union * 4
}

/// Returns `Some(reason)` when a candidate progress update is redundant with the previously
/// emitted progress update for the same turn.
pub(super) fn duplicate_progress_reason(
    previous: Option<&EmittedProgress>,
    candidate_text: &str,
    worker_fingerprint: u64,
    interval: Duration,
    now: Instant,
) -> Option<&'static str> {
    let prev = previous?;
    let normalized = normalize_progress_text(candidate_text);
    if !normalized.is_empty() && normalized == prev.normalized_text {
        return Some("duplicate_progress_text");
    }
    if worker_fingerprint == prev.worker_fingerprint {
        if now.saturating_duration_since(prev.emitted_at) < interval.saturating_mul(4) {
            return Some("unchanged_worker_cooldown");
        }
        if prev.unchanged_pings >= MAX_UNCHANGED_PROGRESS_PINGS {
            return Some("unchanged_progress_cap");
        }
        if tokens_overlap_high(&normalized, &prev.normalized_text) {
            return Some("redundant_progress_text");
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::casual_director::WorkerSnapshot;

    fn sample_snapshot(tool_count: u64, edited: &[&str], last_words: &str) -> TrajectorySnapshot {
        TrajectorySnapshot {
            session: "neon-fixer".into(),
            backend: "agy-acp".into(),
            model: "gemini-4-neon-high".into(),
            published_chat_turns: Vec::new(),
            worker: WorkerSnapshot {
                busy: true,
                for_the_chat: true,
                worker_steerable: false,
                turn_id: Some(1),
                pid: None,
                active_brief: Some("Fix failing tests".into()),
                tool_count,
                running_tools: vec!["Bash: pytest".into()],
                recent_tools: vec!["Bash: pytest (Running)".into()],
                in_flight_worker_commentary: vec![last_words.into()],
                queued_requests: Vec::new(),
                edited_files: edited.iter().map(|s| (*s).to_owned()).collect(),
                git_status_short: edited.join("\n"),
            },
            workspace: None,
        }
    }

    #[test]
    fn suppresses_exact_duplicate_text_even_when_worker_state_advances() {
        let now = Instant::now();
        let interval = Duration::from_secs(20);
        let prev = EmittedProgress {
            emitted_at: now - Duration::from_secs(120),
            tool_count: 2,
            worker_fingerprint: 111,
            normalized_text: normalize_progress_text("Baseline suite still running, no edits yet."),
            unchanged_pings: 0,
        };
        assert_eq!(
            duplicate_progress_reason(
                Some(&prev),
                "  Baseline suite still running — no edits yet! ",
                222,
                interval,
                now,
            ),
            Some("duplicate_progress_text")
        );
    }

    #[test]
    fn suppresses_unchanged_worker_within_extended_cooldown_and_caps_repings() {
        let now = Instant::now();
        let interval = Duration::from_secs(20);
        let fp = worker_progress_fingerprint(&sample_snapshot(2, &[], "running baseline"));
        let recent_prev = EmittedProgress {
            emitted_at: now - Duration::from_secs(25),
            tool_count: 2,
            worker_fingerprint: fp,
            normalized_text: normalize_progress_text("Running baseline checks; no files edited."),
            unchanged_pings: 0,
        };
        assert_eq!(
            duplicate_progress_reason(
                Some(&recent_prev),
                "Completely different wording about baseline checks.",
                fp,
                interval,
                now,
            ),
            Some("unchanged_worker_cooldown")
        );

        // After extended cooldown (4 * 20s = 80s), near-duplicate wording is still suppressed.
        let older_prev = EmittedProgress {
            emitted_at: now - Duration::from_secs(90),
            ..recent_prev.clone()
        };
        assert_eq!(
            duplicate_progress_reason(
                Some(&older_prev),
                "Running baseline checks; no files edited yet.",
                fp,
                interval,
                now,
            ),
            Some("redundant_progress_text")
        );

        // Distinct wording after extended cooldown is allowed once, then capped.
        assert_eq!(
            duplicate_progress_reason(
                Some(&older_prev),
                "Still waiting on the long remote test run to finish.",
                fp,
                interval,
                now,
            ),
            None
        );
        let capped_prev = EmittedProgress {
            unchanged_pings: MAX_UNCHANGED_PROGRESS_PINGS,
            ..older_prev
        };
        assert_eq!(
            duplicate_progress_reason(
                Some(&capped_prev),
                "Another distinct update while nothing changed.",
                fp,
                interval,
                now,
            ),
            Some("unchanged_progress_cap")
        );
    }

    #[test]
    fn allows_new_milestone_when_worker_progress_fingerprint_changes() {
        let now = Instant::now();
        let interval = Duration::from_secs(20);
        let before_fp = worker_progress_fingerprint(&sample_snapshot(2, &[], "running baseline"));
        let after_fp =
            worker_progress_fingerprint(&sample_snapshot(4, &["auth.py"], "3 passed, 0 failed"));
        assert_ne!(before_fp, after_fp);
        let prev = EmittedProgress {
            emitted_at: now - Duration::from_secs(25),
            tool_count: 2,
            worker_fingerprint: before_fp,
            normalized_text: normalize_progress_text("Running baseline checks; no files edited."),
            unchanged_pings: 1,
        };
        assert_eq!(
            duplicate_progress_reason(
                Some(&prev),
                "Edited auth.py and verification passed (3 passed, 0 failed).",
                after_fp,
                interval,
                now,
            ),
            None
        );
    }

    #[test]
    fn extends_polling_cooldown_after_first_progress_update() {
        let interval = Duration::from_secs(20);
        assert_eq!(next_check_cooldown(None, 0, interval), interval);
        let prev = EmittedProgress {
            emitted_at: Instant::now(),
            tool_count: 3,
            worker_fingerprint: 1,
            normalized_text: "status".into(),
            unchanged_pings: 0,
        };
        assert_eq!(
            next_check_cooldown(Some(&prev), 3, interval),
            Duration::from_secs(80)
        );
        assert_eq!(
            next_check_cooldown(Some(&prev), 4, interval),
            Duration::from_secs(40)
        );
    }
}
