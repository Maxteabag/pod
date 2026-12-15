use clarp_core::{prefs, presentation, protocol::Message, settings::Settings};
use slint::{Model, VecModel};

use super::{PaneState, boxed_signature, live_source, row_signature};
use crate::MessageRow;
use crate::scroll_book::HeightBook;
use crate::view::{RowCache, sync_rows};

fn signature(row: &MessageRow) -> String {
    row_signature(&[], row, None, 0, &Default::default(), "")
}

#[test]
fn signature_distinguishes_the_displayed_time_from_no_time_and_other_times() {
    let mut row = MessageRow::default();
    let hidden = signature(&row);
    row.stamp = "10:00".into();
    let shown = signature(&row);
    assert_ne!(hidden, shown);
    row.stamp = "10:01".into();
    assert_ne!(shown, signature(&row));
}

#[test]
fn switching_the_same_chat_remeasures_only_rows_whose_clock_changes() {
    let messages = [("timed", "2026-09-29T10:00:00Z"), ("untimed", "")].map(|(id, timestamp)| {
        Message::from_json(
            serde_json::json!({"id": id, "role": "user", "text": id, "timestamp": timestamp})
                .as_object()
                .unwrap(),
        )
    });
    let source =
        presentation::present(&messages, &mut presentation::Settings::default(), None).rows;
    let mut settings = Settings::in_memory();
    let mut cache = RowCache::default();
    let mut project = |theme: &str| {
        settings.set(prefs::THEME_KEY, theme);
        let mut rows = cache.rows(&source, false, &Default::default(), "chat", None, None);
        if !prefs::flag(&settings, "timestamps") {
            for row in &mut rows {
                row.stamp = Default::default();
            }
        }
        let shown: Vec<_> = source
            .iter()
            .zip(&rows)
            .map(|(src, row)| {
                (
                    src.clone(),
                    row.expanded,
                    signature(row),
                    row.id.to_string(),
                )
            })
            .collect();
        (shown, rows)
    };
    let (mut shown, rows) = project("studio-dark");
    let blocks = rows[0].blocks.clone();
    let model = VecModel::from(rows);
    let mut book = HeightBook::default();
    assert!(book.update_if_dirty(&model));
    for request in book.measure.iter().collect::<Vec<_>>() {
        book.measured(request.batch, &request.row.id, 80., 800.);
    }
    assert!(!book.update_if_dirty(&model));
    for (theme, visible) in [("cyber-terminal", true), ("studio-dark", false)] {
        let (fresh, rows) = project(theme);
        assert_eq!(shown[0].0, fresh[0].0, "the source stays the same");
        assert_ne!(shown[0].2, fresh[0].2, "{theme} changes the projected time");
        assert_eq!(shown[1], fresh[1], "no clock on an undated message");
        let delta = sync_rows(&model, &mut shown, fresh, rows, false, |id| book.invalidate(id));
        assert_eq!(delta, (0, 0, 1));
        let timed = model.row_data(0).unwrap();
        assert_eq!(!timed.stamp.is_empty(), visible);
        assert_eq!(timed.blocks, blocks);
        book.mark_rows_changed();
        assert!(book.update_if_dirty(&model));
        assert_eq!(book.progress(), (1, 1));
        assert_eq!(
            book.before.row_data(2),
            Some(if visible { 160. } else { 180. })
        );
        let request = book.measure.row_data(0).unwrap();
        assert_eq!(request.row.id, "timed");
        book.measured(
            request.batch,
            "timed",
            if visible { 100. } else { 80. },
            800.,
        );
        assert!(!book.update_if_dirty(&model));
        assert_eq!(book.progress(), (2, 0));
    }
    assert_eq!(cache.built, 2, "no Markdown rebuilt");
}

#[test]
fn a_clock_change_does_not_hide_concurrent_news_or_raise_news_by_itself() {
    let mut pane = PaneState::new("pane");
    pane.report.follows = false;
    let mut row = MessageRow::default();
    let band = |row: &MessageRow| boxed_signature(&signature(row), "bottom");
    pane.shown
        .push((Default::default(), false, band(&row), "reply".into()));
    pane.record_tail();
    row.stamp = "10:00".into();
    pane.shown[0].2 = band(&row);
    pane.record_tail();
    assert!(!pane.view.news);

    row.stamp = Default::default();
    row.work_key = "work".into();
    pane.shown[0].2 = band(&row);
    pane.record_tail();
    assert!(pane.view.news, "new work on the same row still counts");
    row.stamp = "10:00".into();
    pane.shown[0].2 = band(&row);
    pane.record_tail();
    assert!(pane.view.news, "changing themes leaves unread news alone");
}

#[test]
fn finding_or_dismissing_the_tail_only_changes_its_presentation() {
    let mut pane = PaneState::new("pane");
    pane.report.follows = false;
    let mut row = MessageRow {
        id: "reply".into(),
        ..Default::default()
    };
    let lit = std::collections::HashSet::from(["reply".to_owned()]);
    let paint = |row: &MessageRow, key: &str| row_signature(&[], row, None, 0, &lit, key);
    pane.shown
        .push((Default::default(), false, paint(&row, ""), "reply".into()));
    pane.record_tail();
    for key in ["route<u>", "route", ""] {
        let shown = paint(&row, key);
        assert_ne!(shown, pane.shown[0].2, "the visible style updates");
        pane.shown[0].2 = shown;
        pane.record_tail();
        assert!(!pane.view.news, "Find is not new content");
    }
    row.work_key = "new".into();
    pane.shown[0].2 = paint(&row, "route<u>");
    pane.record_tail();
    assert!(pane.view.news, "real changes are still visible");
}

#[test]
fn upload_image_handshake_repaints_without_reporting_new_messages() {
    let mut pane = PaneState::new("pane");
    pane.report.follows = false;
    for (index, kind) in ["attachment", "images", "attachment"].into_iter().enumerate() {
        let row = MessageRow {
            blocks: slint::ModelRc::new(VecModel::from(vec![crate::MessageBlock {
                kind: kind.into(),
                ..Default::default()
            }])),
            ..Default::default()
        };
        let value = row_signature(&[], &row, Some("host"), index as u64, &Default::default(), "");
        if let Some(old) = pane.shown.first() {
            assert_ne!(old.2, value);
        }
        pane.shown = vec![(Default::default(), false, value, "message".into())];
        pane.record_tail();
        assert!(!pane.view.news);
    }
}

#[test]
fn reloading_the_same_image_updates_its_view_without_marking_it_as_news() {
    let mut pane = PaneState::new("pane");
    pane.report.follows = false;
    let mut row = MessageRow {
        blocks: slint::ModelRc::new(VecModel::from(vec![crate::MessageBlock {
            kind: "images".into(),
            ..Default::default()
        }])),
        ..Default::default()
    };
    let band = |row: &MessageRow, revision| {
        let value = row_signature(&[], row, Some("host"), revision, &Default::default(), "");
        boxed_signature(&value, "bottom")
    };
    pane.shown
        .push((Default::default(), false, band(&row, 1), "reply".into()));
    pane.record_tail();
    let refreshed = band(&row, 2);
    assert_ne!(
        pane.shown[0].2, refreshed,
        "an image revision must still reach sync_rows"
    );
    pane.shown[0].2 = refreshed;
    pane.record_tail();
    assert!(
        !pane.view.news,
        "returning to the same image should not mark it unread"
    );
    row.stamp = "10:00".into();
    pane.shown[0].2 = band(&row, 3);
    pane.record_tail();
    assert!(!pane.view.news);
    row.work_key = "new work".into();
    pane.shown[0].2 = band(&row, 4);
    pane.record_tail();
    assert!(pane.view.news, "real work still changes the durable tail");
}

#[test]
fn a_new_revision_on_the_last_live_row_still_counts_as_news() {
    let mut pane = PaneState::new("pane");
    pane.report.follows = false;
    let mut entry = clarp_core::live_present::Entry {
        key: "live:message".into(),
        ..Default::default()
    };
    pane.shown.push(live_source(&entry));
    pane.record_tail();
    entry.rev += 1;
    pane.shown[0] = live_source(&entry);
    pane.record_tail();
    assert!(pane.view.news);
}
