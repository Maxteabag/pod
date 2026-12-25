//! Deterministic Desktop Explorer navigation and live-preview stress tests.
//!
//! Exercises 200-chat rosters under 30 Hz held-down key-repeat bursts,
//! verifying (the 60 Hz burst, the time budget and the cached cursor probes
//! are held by `desktop_ux_stress.rs`):
//! - Live-preview coalescing across a burst down and a burst back up
//! - Zero stale selections after Enter/cancel, turning preview off, or late
//!   generation callbacks
//! - Boundary safety at index 0, len - 1, single-item, and empty lists

use std::time::Duration;

use clarp_presenter::explorer_nav::{
    ExplorerCursor, LIVE_PREVIEW_DEBOUNCE, LivePreviewCoalescer,
};

fn fleet(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("agent-{i:03}")).collect()
}

#[test]
fn rapid_30hz_held_down_and_up_bursts_coalesce_cleanly() {
    let sessions = fleet(200);
    let mut cursor = ExplorerCursor::new();
    let mut coalescer = LivePreviewCoalescer::default();

    let mut current = sessions[0].clone();
    let mut selected = sessions[0].clone();
    let mut preview_fires = Vec::new();
    let mut now = Duration::ZERO;
    let tick_30hz = Duration::from_millis(33); // ~30 Hz key repeat

    // Burst 1: 60 steps down in ~2 seconds.
    for _ in 0..60 {
        now += tick_30hz;
        let idx = cursor
            .step(sessions.len(), &current, 1, |i, s| sessions[i] == s)
            .unwrap();
        current = sessions[idx].clone();
        coalescer.schedule(&current, now, true, &selected);
        if let Some(target) = coalescer.poll_due(now) {
            selected = target.clone();
            preview_fires.push(target);
        }
    }
    assert_eq!(preview_fires.len(), 0);
    now += LIVE_PREVIEW_DEBOUNCE;
    if let Some(target) = coalescer.poll_due(now) {
        selected = target.clone();
        preview_fires.push(target);
    }
    assert_eq!(preview_fires, vec!["agent-060"]);

    // Burst 2: 35 steps up at 30 Hz, then settle.
    for _ in 0..35 {
        now += tick_30hz;
        let idx = cursor
            .step(sessions.len(), &current, -1, |i, s| sessions[i] == s)
            .unwrap();
        current = sessions[idx].clone();
        coalescer.schedule(&current, now, true, &selected);
        if let Some(target) = coalescer.poll_due(now) {
            selected = target.clone();
            preview_fires.push(target);
        }
    }
    now += LIVE_PREVIEW_DEBOUNCE;
    if let Some(target) = coalescer.poll_due(now) {
        selected = target.clone();
        preview_fires.push(target);
    }

    assert_eq!(cursor.index(), Some(25));
    assert_eq!(current, "agent-025");
    assert_eq!(selected, "agent-025");
    assert_eq!(preview_fires, vec!["agent-060", "agent-025"]);
}

#[test]
fn explicit_enter_cancel_and_generation_guard_prevent_stale_preview() {
    let sessions = fleet(200);
    let mut cursor = ExplorerCursor::new();
    let mut coalescer = LivePreviewCoalescer::default();

    let mut current = sessions[0].clone();
    let mut now = Duration::from_millis(100);
    for _ in 0..15 {
        now += Duration::from_millis(20);
        let idx = cursor
            .step(sessions.len(), &current, 1, |i, s| sessions[i] == s)
            .unwrap();
        current = sessions[idx].clone();
        assert!(coalescer.schedule(&current, now, true, "agent-000"));
    }
    let stale_gen = coalescer.generation();
    assert_eq!(coalescer.pending_session(), Some("agent-015"));

    // User presses Enter (or clicks another chat) before 90ms debounce expires.
    assert!(coalescer.cancel());
    assert_eq!(coalescer.pending_session(), None);
    assert_eq!(coalescer.take_if_generation(stale_gen), None);
    assert_eq!(coalescer.poll_due(now + Duration::from_secs(1)), None);

    // Turning live preview off cancels any armed timer immediately.
    now += Duration::from_millis(10);
    assert!(coalescer.schedule("agent-020", now, true, "agent-015"));
    let gen_before_off = coalescer.generation();
    assert!(!coalescer.schedule("agent-021", now + Duration::from_millis(10), false, "agent-015"));
    assert_eq!(coalescer.pending_session(), None);
    assert_eq!(coalescer.take_if_generation(gen_before_off), None);

    // Skipping pair rooms and already-selected sessions cancels pending previews.
    assert!(coalescer.schedule("agent-022", now + Duration::from_millis(20), true, "agent-015"));
    assert!(!coalescer.schedule("pair:a:b", now + Duration::from_millis(30), true, "agent-015"));
    assert_eq!(coalescer.pending_session(), None);

    assert!(coalescer.schedule("agent-023", now + Duration::from_millis(40), true, "agent-015"));
    assert!(!coalescer.schedule("agent-015", now + Duration::from_millis(50), true, "agent-015"));
    assert_eq!(coalescer.pending_session(), None);
}

#[test]
fn cursor_handles_empty_single_boundaries_and_external_reorder() {
    let mut cursor = ExplorerCursor::new();

    // Empty list: zero panics across all operations.
    assert_eq!(cursor.step(0, "", 1, |_, _| false), None);
    assert_eq!(cursor.step(0, "agent-000", -1, |_, _| false), None);
    assert_eq!(cursor.step_wrapping(0, "agent-000", 1, |_, _| false), None);
    assert_eq!(cursor.jump_top(0), None);
    assert_eq!(cursor.jump_bottom(0), None);

    // Single-item list: stays at 0 without panicking.
    let single = fleet(1);
    assert_eq!(cursor.step(1, "", 1, |i, s| single[i] == s), Some(0));
    assert_eq!(cursor.step(1, "agent-000", 1, |i, s| single[i] == s), Some(0));
    assert_eq!(cursor.step(1, "agent-000", -1, |i, s| single[i] == s), Some(0));
    assert_eq!(cursor.jump_top(1), Some(0));
    assert_eq!(cursor.jump_bottom(1), Some(0));

    // Boundary clamping on a 200-item roster.
    let mut sessions = fleet(200);
    assert_eq!(cursor.jump_top(sessions.len()), Some(0));
    assert_eq!(
        cursor.step(sessions.len(), "agent-000", -1, |i, s| sessions[i] == s),
        Some(0)
    );
    assert_eq!(
        cursor.step(sessions.len(), "agent-000", -50, |i, s| sessions[i] == s),
        Some(0)
    );
    assert_eq!(cursor.jump_bottom(sessions.len()), Some(199));
    assert_eq!(
        cursor.step(sessions.len(), "agent-199", 1, |i, s| sessions[i] == s),
        Some(199)
    );
    assert_eq!(
        cursor.step(sessions.len(), "agent-199", 50, |i, s| sessions[i] == s),
        Some(199)
    );

    // Wrap-around stepping at boundaries.
    assert_eq!(
        cursor.step_wrapping(sessions.len(), "agent-199", 1, |i, s| sessions[i] == s),
        Some(0)
    );
    assert_eq!(
        cursor.step_wrapping(sessions.len(), "agent-000", -1, |i, s| sessions[i] == s),
        Some(199)
    );

    // External list reorder: stale hint still resolves accurately.
    cursor.set_hint(Some(10));
    sessions.swap(10, 145);
    assert_eq!(
        cursor.step(sessions.len(), "agent-010", 1, |i, s| sessions[i] == s),
        Some(146)
    );
    assert_eq!(cursor.index(), Some(146));
}
