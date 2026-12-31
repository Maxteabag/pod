use super::*;

fn row(id: &str) -> MessageRow {
    MessageRow { id: id.into(), ..MessageRow::default() }
}

fn rows(count: usize) -> Rc<VecModel<MessageRow>> {
    Rc::new(VecModel::from((0..count).map(|i| row(&format!("r{i}"))).collect::<Vec<_>>()))
}

/// Measures every batch the book sends at `height(id)`, as the
/// transcript does, until nothing is left.
fn measure_all(book: &mut HeightBook, rows: &VecModel<MessageRow>, height: impl Fn(&str) -> f32) -> usize {
    let mut batches = 0;
    while book.update(rows) {
        let sent: Vec<MeasureRow> = book.measure.iter().collect();
        assert!(!sent.is_empty() && sent.len() <= BATCH, "a batch of up to {BATCH} rows: {}", sent.len());
        assert!(sent.iter().all(|m| book.height(&m.row.id).is_none()) || sent.len() <= CHANGED_BATCH, "rows that only changed go a couple at a time");
        // A row reports as it is created, then laid out.
        for m in sent {
            book.measured(m.batch, &m.row.id, 14.0, 800.0);
            book.measured(m.batch, &m.row.id, height(&m.row.id), 800.0);
        }
        batches += 1;
        assert!(batches < 100, "the book finishes");
    }
    batches
}

/// Measures as the app does, reading the rows only when they changed;
/// the batches it took.
fn finish(book: &mut HeightBook, rows: &VecModel<MessageRow>, height: f32) -> usize {
    let mut batches = 0;
    while book.update_if_dirty(rows) {
        for m in book.measure.iter().collect::<Vec<_>>() {
            book.measured(m.batch, &m.row.id, height, 800.0);
        }
        batches += 1;
        assert!(batches < 100, "the book finishes");
    }
    batches
}

/// Every row is measured, the latest first, and the chat's height is
/// their sum, whatever order the rows were drawn in.
#[test]
fn the_chat_is_as_tall_as_its_measured_rows() {
    let model = rows(40);
    let mut book = HeightBook::default();
    book.update(&model);
    let first: Vec<SharedString> = book.measure.iter().map(|m| m.row.id).collect();
    assert_eq!(first.first().map(|s| s.as_str()), Some("r39"), "the latest rows are measured first");
    let height = |id: &str| 50.0 + id[1..].parse::<f32>().unwrap_or(0.0);
    assert_eq!(measure_all(&mut book, &model, height), 5);
    let before: Vec<f32> = book.before.iter().collect();
    assert_eq!(before.len(), 41);
    let total: f32 = (0..40).map(|i| 50.0 + i as f32).sum();
    assert_eq!(before[40], total);
    assert_eq!(before[1], 50.0);
    assert!(!book.update(&model));
    assert_eq!(book.progress(), (40, 0));
}

/// A row that changes is measured again; the others keep their heights.
#[test]
fn a_changed_row_is_measured_again() {
    let model = rows(20);
    let mut book = HeightBook::default();
    measure_all(&mut book, &model, |_| 100.0);
    model.set_row_data(5, MessageRow { stamp: "12:00".into(), ..row("r5") });
    assert!(book.update(&model), "the changed row goes out");
    let sent: Vec<SharedString> = book.measure.iter().map(|m| m.row.id).collect();
    assert_eq!(sent, vec![SharedString::from("r5")]);
    measure_all(&mut book, &model, |id| if id == "r5" { 300.0 } else { 100.0 });
    assert_eq!(book.before.row_data(20), Some(19.0 * 100.0 + 300.0));
}

/// A changed row waits a moment before it is laid out off screen: on
/// screen, it reports its drawn height first.
#[test]
fn a_changed_row_on_screen_reports_itself() {
    let model = rows(20);
    let mut book = HeightBook::new();
    measure_all(&mut book, &model, |_| 100.0);
    model.set_row_data(5, MessageRow { stamp: "12:00".into(), ..row("r5") });
    assert!(book.update(&model), "the changed row waits");
    assert_eq!(book.measure.row_count(), 0, "nothing is laid out off screen yet");
    assert_eq!(book.progress(), (19, 1));
    assert!(book.shown(&model, "r5", 250.0, 800.0));
    assert!(!book.update(&model));
    assert_eq!(book.before.row_data(20), Some(19.0 * 100.0 + 250.0));
}

/// Rows not measured yet count as the average of those that are, and a
/// late report from an old batch is ignored.
#[test]
fn unmeasured_rows_count_as_the_average() {
    let model = rows(32);
    let mut book = HeightBook::default();
    book.update(&model);
    let sent: Vec<MeasureRow> = book.measure.iter().collect();
    for m in &sent {
        book.measured(m.batch, &m.row.id, 200.0, 800.0);
    }
    book.measured(sent[0].batch - 1, "r0", 5.0, 800.0);
    book.update(&model);
    assert_eq!(book.before.row_data(32), Some(32.0 * 200.0), "an old batch's report is ignored");
}

/// Another width measures everything again; meanwhile each row keeps
/// its old height, so the chat's height holds.
#[test]
fn another_width_measures_again() {
    let model = rows(10);
    let mut book = HeightBook::default();
    measure_all(&mut book, &model, |_| 100.0);
    assert!(book.shown(&model, "r3", 100.0, 900.0), "a row drawn at another width is news");
    assert!(book.update(&model), "the rest are measured again");
    assert_eq!(book.progress(), (1, 9));
    assert_eq!(book.before.row_data(10), Some(1000.0), "old heights stand in");
    book.relayout();
    assert!(book.update(&model));
    assert_eq!(book.progress(), (0, 10), "a new text size measures every row again");
    assert_eq!(book.before.row_data(10), Some(1000.0));
}

/// Rows go a couple at a time while the window is being resized, and in
/// whole batches once it rests: every batch costs a frame.
#[test]
fn a_long_chat_at_a_new_width_takes_whole_batches_once_the_layout_rests() {
    let model = rows(200);
    let mut book = HeightBook::default();
    measure_all(&mut book, &model, |_| 100.0);
    book.relayout();
    assert!(book.update_if_dirty(&model));
    assert_eq!(book.measure.row_count(), CHANGED_BATCH);
    book.laid_out = None;
    assert!(finish(&mut book, &model, 90.0) <= 40, "about 200 / {BATCH} batches, the last {MANY} rows in pairs");
    assert_eq!(book.before.row_data(200), Some(200.0 * 90.0));
}

/// Two rows with one id are both measured, and the book comes to rest.
#[test]
fn rows_that_share_an_id_do_not_keep_the_book_busy() {
    let model = Rc::new(VecModel::from(vec![row("a"), row("b"), row("a")]));
    let mut book = HeightBook::default();
    assert!(finish(&mut book, &model, 50.0) < 5);
    assert_eq!(book.before.row_data(3), Some(150.0));
}

#[test]
fn row_at_finds_the_row_a_distance_falls_on() {
    let model = rows(4);
    let mut book = HeightBook::default();
    measure_all(&mut book, &model, |id| if id == "r1" { 300.0 } else { 100.0 });
    assert_eq!(book.row_at(0.0), 0);
    assert_eq!(book.row_at(99.0), 0);
    assert_eq!(book.row_at(100.0), 1);
    assert_eq!(book.row_at(399.0), 1);
    assert_eq!(book.row_at(400.0), 2);
    assert_eq!(book.row_at(10_000.0), 3);
    assert_eq!(book.row_at(-5.0), 0);
}

#[test]
fn invalidate_marks_row_stale_while_preserving_prior_height() {
    let model = rows(5);
    let mut book = HeightBook::default();
    measure_all(&mut book, &model, |_| 100.0);
    assert_eq!(book.before.row_data(5), Some(500.0));
    book.invalidate("r2");
    assert!(book.update(&model), "invalidated row schedules re-measurement");
    assert_eq!(book.before.row_data(5), Some(500.0), "prior height stands in until re-measured");
    let sent: Vec<SharedString> = book.measure.iter().map(|m| m.row.id).collect();
    assert_eq!(sent, vec![SharedString::from("r2")]);
    measure_all(&mut book, &model, |id| if id == "r2" { 220.0 } else { 100.0 });
    assert_eq!(book.before.row_data(5), Some(620.0));
}

#[test]
fn update_if_dirty_skips_clean_book_and_shown_fast_path_recognises_unchanged_rows() {
    let model = rows(8);
    let mut book = HeightBook::new();
    measure_all(&mut book, &model, |_| 100.0);
    assert!(!book.update_if_dirty(&model), "clean book is an O(1) no-op");
    assert!(!book.shown(&model, "r3", 100.0, 800.0), "unchanged drawn height hits O(1) fast path");
    assert!(book.shown(&model, "r3", 140.0, 800.0), "drawn height change marks dirty");
    assert!(!book.update_if_dirty(&model));
    assert_eq!(book.before.row_data(8), Some(7.0 * 100.0 + 140.0));
}

#[test]
fn refresh_row_same_height_keeps_clean_book_without_remeasuring() {
    let model = rows(4);
    let mut book = HeightBook::new();
    measure_all(&mut book, &model, |_| 100.0);
    let mut ticked = model.row_data(3).unwrap();
    ticked.live.meta = "0:05".into();
    model.set_row_data(3, ticked.clone());
    assert!(book.refresh_row_same_height(&ticked));
    assert!(!book.update_if_dirty(&model), "same-height live tick does not re-measure");
    assert!(!book.update(&model), "full update agrees the refreshed row is still current");
}

/// A streamed reply: its row alone is measured again, also while it
/// goes on growing, and back at its old words it has its old height.
#[test]
fn one_changed_row_is_measured_again_without_reading_the_others() {
    let model = rows(20);
    let mut book = HeightBook::default();
    finish(&mut book, &model, 100.0);
    let version = book.rows_version;
    for (stamp, height) in [("12:00", 140.0), ("12:01", 180.0)] {
        let grown = MessageRow {
            stamp: stamp.into(),
            ..row("r19")
        };
        book.mark_row_changed(&grown);
        model.set_row_data(19, grown);
        assert!(book.update_if_dirty(&model));
        let sent: Vec<SharedString> = book.measure.iter().map(|m| m.row.id).collect();
        assert_eq!(sent, vec![SharedString::from("r19")]);
        assert_eq!(
            finish_out(&mut book, &model, height),
            0,
            "nothing else goes out"
        );
        assert_eq!(book.before.row_data(20), Some(19.0 * 100.0 + height));
    }
    assert_eq!(
        book.rows_version, version,
        "the other rows still count as read"
    );
    assert!(!book.update(&model), "a full read agrees");
    book.mark_row_changed(&MessageRow {
        stamp: "12:02".into(),
        ..row("r19")
    });
    let back = model.row_data(19).unwrap();
    book.mark_row_changed(&back);
    assert!(!book.update_if_dirty(&model), "the row it was measured for");
}

/// Reports the batch out at `height`; the batches sent after it.
fn finish_out(book: &mut HeightBook, rows: &VecModel<MessageRow>, height: f32) -> usize {
    for m in book.measure.iter().collect::<Vec<_>>() {
        book.measured(m.batch, &m.row.id, height, 800.0);
    }
    finish(book, rows, height)
}

/// A row that changes while it is out for measuring, and one the book
/// has not read yet, are read with all the others.
#[test]
fn a_row_changed_while_it_is_out_is_measured_as_it_is_now() {
    let model = rows(4);
    let mut book = HeightBook::default();
    let early = MessageRow {
        stamp: "11:59".into(),
        ..row("r0")
    };
    book.mark_row_changed(&early);
    model.set_row_data(0, early);
    assert!(book.update_if_dirty(&model));
    let sent: Vec<MeasureRow> = book.measure.iter().collect();
    let grown = MessageRow {
        stamp: "12:01".into(),
        ..row("r2")
    };
    book.mark_row_changed(&grown);
    model.set_row_data(2, grown);
    for m in &sent {
        book.measured(m.batch, &m.row.id, 60.0, 800.0);
    }
    assert!(book.update_if_dirty(&model));
    let again: Vec<SharedString> = book.measure.iter().map(|m| m.row.id).collect();
    assert_eq!(again, vec![SharedString::from("r2")]);
    assert_eq!(finish_out(&mut book, &model, 180.0), 0);
    assert_eq!(book.before.row_data(4), Some(3.0 * 60.0 + 180.0));
}

#[test]
fn saved_heights_restore_scrollbar_without_remeasuring() {
    let model = rows(12);
    let mut book = HeightBook::new();
    measure_all(&mut book, &model, |_| 90.0);
    let saved = book.take_saved();
    assert_eq!(book.progress(), (0, 0));
    book.restore_saved(saved);
    assert!(!book.update_if_dirty(&model), "restored heights match all rows immediately");
    assert_eq!(book.progress(), (12, 0));
    assert_eq!(book.before.row_data(12), Some(12.0 * 90.0));
    assert_eq!(book.measure.row_count(), 0);
}

#[test]
fn adaptive_batch_shrinks_on_heavy_layouts_and_recovers_when_fast() {
    assert_eq!(adapt_batch_params(8, Duration::from_millis(220)), (1, HEAVY_PAUSE));
    assert_eq!(adapt_batch_params(8, Duration::from_millis(90)), (4, HEAVY_PAUSE));
    assert_eq!(adapt_batch_params(4, Duration::from_millis(45)), (2, SLOW_PAUSE));
    assert_eq!(adapt_batch_params(1, Duration::from_millis(8)), (2, PAUSE));
    assert_eq!(adapt_batch_params(2, Duration::from_millis(8)), (4, PAUSE));
    assert_eq!(adapt_batch_params(4, Duration::from_millis(8)), (8, PAUSE));
    assert_eq!(adapt_batch_params(8, Duration::from_millis(8)), (8, PAUSE));
}

#[test]
fn update_if_dirty_measures_multiple_batches_via_cached_ids_without_rescan() {
    let model = rows(24);
    let mut book = HeightBook::new();
    assert!(finish(&mut book, &model, 75.0) < 20);
    assert_eq!(book.progress(), (24, 0));
    assert_eq!(book.before.row_data(24), Some(24.0 * 75.0));
}

#[test]
fn mutation_while_batch_in_flight_is_not_stamped_with_new_version() {
    let model = rows(4);
    let mut book = HeightBook::default();
    assert!(book.update_if_dirty(&model));
    let sent: Vec<MeasureRow> = book.measure.iter().collect();
    // Mutate r2 while the batch is in flight and notify the book.
    model.set_row_data(2, MessageRow { stamp: "12:01".into(), ..row("r2") });
    book.mark_rows_changed();
    assert!(book.update_if_dirty(&model), "intermediate update while batch still in flight");
    // Now the old batch finishes reporting with r2's pre-mutation height.
    for m in &sent {
        book.measured(m.batch, &m.row.id, 60.0, 800.0);
    }
    // Next update must detect r2 changed and re-measure it (not treat 60.0 as current).
    assert!(book.update_if_dirty(&model));
    let remeasure: Vec<SharedString> = book.measure.iter().map(|m| m.row.id).collect();
    assert_eq!(remeasure, vec![SharedString::from("r2")]);
    for m in book.measure.iter().collect::<Vec<_>>() {
        book.measured(m.batch, &m.row.id, 180.0, 800.0);
    }
    assert!(!book.update_if_dirty(&model));
    assert_eq!(book.before.row_data(4), Some(3.0 * 60.0 + 180.0));
}
