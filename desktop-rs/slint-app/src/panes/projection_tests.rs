use clarp_core::{prefs, presentation, protocol::Message, settings::Settings};
use slint::{Model, VecModel};

use super::row_signature;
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
        let delta = sync_rows(&model, &mut shown, fresh, rows, |id| book.invalidate(id));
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
