use std::collections::HashSet;

use clarp_core::json::Object;
use clarp_core::live::LiveView;
use clarp_core::live_present::{Entry, Kind};
use clarp_core::presentation::{ALWAYS_VISIBLE, GROUPED, GROUP_OLD, HIDE_WHEN_DONE};
use clarp_core::protocol::{Agent, Message};

use super::*;
use crate::ports::LiveDataPort;

#[derive(Default)]
struct FakeLivePort {
    active: bool,
    feedback: Option<(String, i64)>,
    view: Option<LiveView>,
    explanations: bool,
    activity_mode: i32,
    main_turn_line: Option<String>,
    coordination_hidden: bool,
    chat_view_conv: bool,
    agent: Option<Agent>,
    rows: Vec<Message>,
    narrator: bool,
    summaries: bool,
    read_into: bool,
}

impl LiveDataPort for FakeLivePort {
    fn send_feedback(&self, _session: &str) -> Option<(&str, i64)> {
        self.feedback.as_ref().map(|(id, elapsed)| (id.as_str(), *elapsed))
    }
    fn live_active(&self, _session: &str) -> bool {
        self.active
    }
    fn live_view(&self, _session: &str) -> Option<&LiveView> {
        self.view.as_ref()
    }
    fn tool_explanations_enabled(&self, _session: &str) -> bool {
        self.explanations
    }
    fn chat_activity_mode(&self, _session: &str) -> i32 {
        self.activity_mode
    }
    fn chat_main_turn_line(&self, _session: &str) -> Option<String> {
        self.main_turn_line.clone()
    }
    fn conversation_coordination_hidden(&self, _session: &str) -> bool {
        self.coordination_hidden
    }
    fn chat_view_conversation(&self, _session: &str) -> bool {
        self.chat_view_conv
    }
    fn find_agent(&self, _session: &str) -> Option<&Agent> {
        self.agent.as_ref()
    }
    fn conversation_rows(&self, _session: &str) -> Option<&[Message]> {
        Some(&self.rows)
    }
    fn narrator_active(&self) -> bool {
        self.narrator
    }
    fn explanation_for(&self, _session: &str, _tool: &Object) -> String {
        String::new()
    }
    fn log_turn_summary(&self) -> bool {
        self.summaries
    }
    fn read_into(&self) -> bool {
        self.read_into
    }
}

#[test]
fn only_a_working_row_shimmers_in_its_kinds_tone() {
    for status in ["running", "pending"] {
        for kind in [Kind::Tool, Kind::Explore, Kind::Plan, Kind::Diff, Kind::Fold] {
            assert_eq!(shimmer(kind, status), "accent", "{kind:?} {status}");
        }
        for kind in [Kind::Reasoning, Kind::Compaction] {
            assert_eq!(shimmer(kind, status), "muted", "{kind:?} {status}");
        }
        assert_eq!(shimmer(Kind::Message, status), "");
    }
    for status in ["completed", "failed", "interrupted", ""] {
        for kind in [
            Kind::Tool,
            Kind::Explore,
            Kind::Reasoning,
            Kind::Compaction,
            Kind::Plan,
            Kind::Diff,
            Kind::Fold,
        ] {
            assert_eq!(shimmer(kind, status), "", "{kind:?} {status}");
        }
    }
}

#[test]
fn the_shimmer_is_readable_and_visible_in_every_theme() {
    use clarp_core::reading_theme::{contrast, themes};
    let mut seen = Vec::new();
    for theme in themes() {
        let id = theme
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned();
        let window = theme
            .get("window")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        for tone in ["accent", "mutedText"] {
            let (low, high) =
                shimmer_colours(theme, tone).unwrap_or_else(|| panic!("{id} has a {tone} shimmer"));
            assert!(
                contrast(&low, window) >= 3.0,
                "{id} {tone}: rest {low} on {window} is {:.2}:1",
                contrast(&low, window)
            );
            assert!(
                contrast(&high, window) >= 3.0,
                "{id} {tone}: glow {high} on {window} is {:.2}:1",
                contrast(&high, window)
            );
            assert!(
                contrast(&low, &high) >= 1.5,
                "{id} {tone}: glow {high} vs {low} is {:.2}:1",
                contrast(&low, &high)
            );
        }
        seen.push(id);
    }
    for id in ["hacker", "word", "sepia"] {
        assert!(seen.iter().any(|s| s == id));
    }
}

#[test]
fn glass_shimmer_keeps_readable_rest_ink_and_a_distinct_crest_on_raised_surfaces() {
    use clarp_core::reading_theme::{contrast, themes};
    for id in ["obsidian-frost-dark", "obsidian-frost-light", "arctic-glass", "obsidian-aurora"] {
        let theme = themes().iter().find(|theme| theme["id"] == id).unwrap();
        for tone in ["accent", "mutedText"] {
            let (low, high) = shimmer_colours(theme, tone).unwrap();
            for surface in ["window", "raised"] {
                let background = theme[surface].as_str().unwrap();
                assert!(contrast(&low, background) >= 4.5, "{id} {tone} on {surface}: {low}");
                assert!(contrast(&high, background) > contrast(&low, background), "{id} {tone} on {surface}: {high}");
            }
            assert!(contrast(&low, &high) >= 2.2, "{id} {tone}: {low} → {high}");
        }
    }
}

#[test]
fn the_pacer_reveals_a_running_message_and_shows_a_settled_one_whole() {
    let mut pacer = Pacer::default();
    let text = "Let me look at the parser and its tests.";
    assert_eq!(pacer.visible("live:a", text, true), "");
    assert!(pacer.behind("live:a", text));
    let targets = vec![("live:a".to_owned(), 0, text.to_owned())];
    let mut frames = 0;
    while pacer.advance(&targets) {
        frames += 1;
        let shown = pacer.visible("live:a", text, true);
        assert!(text.starts_with(shown) && shown.len() < text.len());
    }
    assert_eq!(pacer.visible("live:a", text, true), text);
    assert!(!pacer.behind("live:a", text));
    assert!(frames >= 2);
    assert!(pacer.frames("live:a") >= 2);
    assert_eq!(pacer.visible("live:b", text, false), text);
}

#[test]
fn pacer_evicts_oldest_entries_beyond_bound() {
    let mut pacer = Pacer::default();
    for i in 0..(MAX_PACER_ENTRIES + 24) {
        let key = format!("live:msg:{i}");
        let _ = pacer.visible(&key, "hello world", false);
    }
    assert!(pacer.len() <= MAX_PACER_ENTRIES);
    assert!(!pacer.contains("live:msg:0"));
    assert!(pacer.contains(&format!("live:msg:{}", MAX_PACER_ENTRIES + 23)));
}

#[test]
fn folds_running_matches_grouped_and_hide_when_done_modes() {
    assert!(folds_running(GROUPED));
    assert!(folds_running(HIDE_WHEN_DONE));
    assert!(!folds_running(ALWAYS_VISIBLE));
    assert!(!folds_running(GROUP_OLD));
}

#[test]
fn signature_changes_whenever_visible_entry_fields_change() {
    let base = Entry {
        key: "live:t".into(),
        kind: Kind::Tool,
        status: "running".into(),
        title: "Cargo".into(),
        meta: "2s".into(),
        ..Entry::default()
    };
    let mut changed = base.clone();
    changed.meta = "3s".into();
    assert_ne!(signature(&base), signature(&changed));
    let mut expanded = base.clone();
    expanded.expanded = true;
    assert_ne!(signature(&base), signature(&expanded));
}

#[test]
fn inactive_port_returns_none_and_not_ticking() {
    let port = FakeLivePort::default();
    assert!(present_unpaced(&port, "s1", &[], &HashSet::new(), 1_000, "Ctrl+.").is_none());
    assert_eq!(status_line(&port, "s1", 1_000, "Ctrl+."), (String::new(), false, String::new(), String::new()));
    assert!(!ticking(&port, "s1"));
    assert!(!running_box_shown(&port, "s1"));
    assert!(!veils(&port, "s1"));
}

#[test]
fn veils_reflects_hidden_coordination_flag() {
    let port = FakeLivePort {
        coordination_hidden: true,
        ..FakeLivePort::default()
    };
    assert!(veils(&port, "s1"));
}

fn feedback_view(id: &str, status: &str) -> LiveView {
    let mut view = LiveView::new();
    let snapshot = serde_json::json!({
        "epoch": "test", "lseq": 1, "server_now_ms": 9000,
        "turn": {"turn_id": id, "status": status, "started_at_ms": 8950},
        "activity": {"state": "thinking", "turn_id": id, "turn_started_ms": 8950}, "items": []
    });
    view.apply_snapshot(snapshot.as_object().unwrap());
    view
}

#[test]
fn local_send_is_one_row_from_enter_through_an_empty_live_turn() {
    let rows = [
        Message { id: "history".into(), view: "conversation".into(), role: "user".into(), ..Default::default() },
        Message { id: "u-new".into(), role: "user".into(), sent_here: true, pending: true, ..Default::default() },
    ];
    for conversation in [false, true] {
        for mode in [GROUPED, HIDE_WHEN_DONE, GROUP_OLD, ALWAYS_VISIBLE] {
            let mut port = FakeLivePort {
                feedback: Some(("new".into(), 2_050)),
                chat_view_conv: conversation,
                activity_mode: mode,
                agent: Some(Agent::default()),
                ..Default::default()
            };
            let one = |p: &FakeLivePort, seconds| {
                let shown = present_unpaced(p, "s", &rows, &HashSet::new(), 9_000, "Ctrl+.").unwrap();
                let working: Vec<_> = shown.entries.iter().filter(|e| e.kind == Kind::Fold && e.status == "running").collect();
                assert_eq!(working.len(), 1, "{conversation} {mode}");
                assert_eq!(working[0].key, "live:fold:new");
                assert_eq!(working[0].meta, if conversation { format!("0:{seconds:02}") } else { format!("{seconds}s") });
                assert!(ticking(p, "s"));
            };
            one(&port, 2);
            port.active = true;
            port.view = Some(feedback_view("old", "completed"));
            one(&port, 2);
            port.agent.as_mut().unwrap().busy = true;
            one(&port, 2);
            port.view = Some(feedback_view("new", "running"));
            one(&port, 0);
            port.agent.as_mut().unwrap().busy = false;
            port.feedback = None;
            port.view = Some(feedback_view("new", "completed"));
            let ended = present_unpaced(&port, "s", &rows, &HashSet::new(), 10_000, "Ctrl+.").unwrap();
            assert!(ended.entries.iter().all(|e| e.status != "running"));
        }
    }
}

#[test]
fn visible_startup_progress_uses_the_live_turn_clock_without_a_status_line() {
    let rows = [Message { id: "u-go".into(), role: "user".into(), view: "conversation".into(), ..Default::default() }];
    for conversation in [true, false] {
        for mode in [GROUPED, HIDE_WHEN_DONE, GROUP_OLD, ALWAYS_VISIBLE] {
            for (stage, title) in [("starting", "Starting"), ("resuming", "Resuming"), ("prompt", "Waiting for response")] {
                let snapshot = serde_json::json!({
                    "epoch":"e", "lseq":1, "server_now_ms":65_000, "items":[],
                    "turn":{"turn_id":"go","status":"running","started_at_ms":1000,"tool_count":0},
                    "activity":{"state":"thinking","startup_phase":stage,"headline":title,"turn_id":"go"}
                });
                let mut view = LiveView::new();
                view.apply_snapshot(snapshot.as_object().unwrap());
                let port = FakeLivePort {
                    active: true, feedback: Some(("go".into(), 2_050)), view: Some(view),
                    chat_view_conv: conversation, activity_mode: mode, agent: Some(Agent::default()),
                    ..FakeLivePort::default()
                };
                let displayed = present_unpaced(&port, "s", &rows, &HashSet::new(), 65_000, "").unwrap();
                assert_eq!(displayed.entries.len(), 1);
                let line = &displayed.entries[0];
                assert_eq!(line.key, "live:fold:go");
                assert!(line.title.starts_with(title), "{conversation} {mode} {:?}", line.title);
                assert_eq!(line.meta, if conversation { "1:04" } else { "1m 04s" });
            }
        }
    }
}

#[test]
fn hiding_coordination_keeps_user_startup_steps_but_never_infers_an_audience() {
    for audience in [Some("user"), Some("agents"), None] {
        let mut snapshot = serde_json::json!({
            "epoch":"e", "lseq":1, "server_now_ms":65_000, "items":[],
            "turn":{"turn_id":"go","status":"running","started_at_ms":1000,"tool_count":0},
            "activity":{"state":"thinking","startup_phase":"prompt","headline":"Waiting for response","turn_id":"go"}
        });
        if let Some(audience) = audience {
            snapshot["turn"]["audience"] = audience.into();
        }
        let mut view = LiveView::new();
        view.apply_snapshot(snapshot.as_object().unwrap());
        let port = FakeLivePort {
            active: true,
            coordination_hidden: true,
            feedback: Some(("go".into(), 2_050)),
            view: Some(view),
            activity_mode: GROUPED,
            agent: Some(Agent::default()),
            ..FakeLivePort::default()
        };
        let shown = present_unpaced(&port, "s", &[], &HashSet::new(), 65_000, "").unwrap();
        assert_eq!(shown.entries.len(), 1);
        let line = &shown.entries[0];
        assert_eq!(line.key, "live:fold:go");
        assert_eq!(line.title == "Waiting for response", audience == Some("user"));
        assert_eq!(line.meta, "1m 04s");
    }
}

#[test]
fn casual_tagged_rows_activate_clean_chat_live_presentation() {
    let rows = [
        Message { id: "u-1".into(), role: "user".into(), trace_id: "t-1".into(), view: "casual".into(), ..Default::default() },
        Message { id: "f-1".into(), role: "assistant".into(), trace_id: "t-1".into(), view: "casual".into(), ..Default::default() },
    ];
    let port = FakeLivePort {
        active: true,
        chat_view_conv: true,
        agent: Some(Agent { busy: true, ..Agent::default() }),
        ..FakeLivePort::default()
    };
    assert!(conversation_view(&port, "s", &rows));
    assert!(running_box_shown(&FakeLivePort { rows: rows.to_vec(), ..port }, "s"));
}
