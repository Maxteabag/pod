//! A wide table's columns in the chat (transcript.slint `TableFit`, #910).
//!
//! The first column stays put, so every row keeps its label. After it the
//! table shows whole columns only, from `first` on, as many as fit; those
//! shown share the room that is left, so the table reaches its block's
//! right edge and no column is ever cut. Scrolling sideways moves `first`
//! a column at a time; a page moves it past the last column shown.
//!
//! Widths are in logical pixels: a column wants its characters (view.rs
//! `table_columns`) times `char`, plus `pad`.

use slint::{ComponentHandle, Model, ModelRc, VecModel};

fn width(chars: i32, char: f32, pad: f32) -> f32 {
    chars.max(1) as f32 * char + pad
}

// The first column is pinned. Add the requested column even if both
// columns will have to shrink, then admit only whole columns.
fn span(columns: &[i32], first: usize, room: f32, char: f32, pad: f32) -> (usize, f32) {
    let mut used = width(columns[0], char, pad) + width(columns[first], char, pad);
    let mut last = first;
    for &chars in &columns[first + 1..] {
        let next = used + width(chars, char, pad);
        if next > room {
            break;
        }
        used = next;
        last += 1;
    }
    (last, used)
}

/// The last visible column, including the first scrolled column.
pub fn last(columns: &[i32], first: i32, room: f32, char: f32, pad: f32) -> i32 {
    if columns.len() < 2 {
        return columns.len() as i32 - 1;
    }
    let first = (first.max(1) as usize).min(columns.len() - 1);
    span(columns, first, room, char, pad).0 as i32
}

/// The earliest start that still shows the last column. Removing columns
/// cannot make the remaining suffix wider. Measure each trial in display
/// order to preserve rounding at the exact right edge.
pub fn end(columns: &[i32], room: f32, char: f32, pad: f32) -> i32 {
    let mut high = columns.len().saturating_sub(1);
    if high <= 1 || span(columns, 1, room, char, pad).0 == high {
        return 1;
    }
    let mut low = 2;
    while low < high {
        let mid = low + (high - low) / 2;
        if span(columns, mid, room, char, pad).0 == columns.len() - 1 {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    high as i32
}

/// Share spare room proportionally between visible columns. Leave all
/// offscreen columns at zero without measuring their text a second time.
pub fn widths(columns: &[i32], first: i32, room: f32, char: f32, pad: f32) -> Vec<f32> {
    let count = columns.len();
    let room = room.max(0.0);
    if count < 2 {
        return vec![room; count];
    }
    let first = (first.max(1) as usize).min(count - 1);
    let (last, used) = span(columns, first, room, char, pad);
    let mut result = vec![0.0; count];
    if used > 0.0 {
        for k in std::iter::once(0).chain(first..=last) {
            let want = width(columns[k], char, pad);
            result[k] = if used <= room {
                want + (room - used) * want / used
            } else {
                want * room / used
            };
        }
    }
    result
}

fn ints(model: &ModelRc<i32>) -> Vec<i32> {
    model.iter().collect()
}

pub fn wire(window: &crate::AppWindow) {
    let fit = window.global::<crate::TableFit>();
    fit.on_widths(|columns, first, room, char, pad| ModelRc::new(VecModel::from(widths(&ints(&columns), first, room, char, pad))));
    fit.on_last(|columns, first, room, char, pad| last(&ints(&columns), first, room, char, pad));
    fit.on_end(|columns, room, char, pad| end(&ints(&columns), room, char, pad));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_complete_suffix_matches_forward_fitting_at_rounding_boundaries() {
        let columns: Vec<i32> = (0..137).map(|i| 3 + i % 29).collect();
        let width = |n: i32| n as f32 * 8.06 + 12.0;
        for first in 1..columns.len() {
            let threshold = columns[first..].iter().fold(width(columns[0]), |n, &c| n + width(c));
            for room in [threshold.next_down(), threshold, threshold.next_up()] {
                let last_column = columns.len() as i32 - 1;
                let expected = (1..=last_column)
                    .find(|&start| last(&columns, start, room, 8.06, 12.0) == last_column)
                    .unwrap();
                assert_eq!(end(&columns, room, 8.06, 12.0), expected);
            }
        }
    }

    // Nine columns wanting 100 px each (10 characters at 10 px).
    fn nine() -> Vec<i32> {
        vec![10; 9]
    }

    #[test]
    fn a_table_that_fits_shows_every_column_and_fills_its_block() {
        let w = widths(&[5, 10, 5], 1, 400.0, 10.0, 0.0);
        assert_eq!(end(&[5, 10, 5], 400.0, 10.0, 0.0), 1);
        assert!((w.iter().sum::<f32>() - 400.0).abs() < 0.01, "{w:?}");
        assert!(w[1] > w[0], "the wider column gets more of the room: {w:?}");
    }

    #[test]
    fn a_wide_table_keeps_its_first_column_and_shows_only_whole_columns_to_the_edge() {
        // Room for the first column and 3.5 more: 3 whole columns show and
        // share the half that is left.
        let room = 450.0;
        for first in 1..=end(&nine(), room, 10.0, 0.0) {
            let w = widths(&nine(), first, room, 10.0, 0.0);
            assert!(w[0] > 0.0, "the first column always shows");
            let shown: Vec<usize> = (0..9).filter(|k| w[*k] > 0.0).collect();
            assert_eq!(shown.len(), 4, "first {first}: {w:?}");
            assert!(shown.iter().all(|k| w[*k] >= 100.0), "no column narrower than it wants: {w:?}");
            assert!((w.iter().sum::<f32>() - room).abs() < 0.01, "reaches the right edge: {w:?}");
        }
        assert_eq!(end(&nine(), room, 10.0, 0.0), 6);
        assert_eq!(last(&nine(), 6, room, 10.0, 0.0), 8, "at its end the last column shows");
        assert_eq!(last(&nine(), 1, room, 10.0, 0.0), 3);
    }

    #[test]
    fn too_narrow_for_two_columns_they_share_the_room() {
        let w = widths(&[20, 20, 20], 1, 300.0, 10.0, 0.0);
        assert_eq!(w[2], 0.0);
        assert!((w[0] + w[1] - 300.0).abs() < 0.01, "{w:?}");
        assert_eq!(last(&[20, 20, 20], 99, 300.0, 10.0, 0.0), 2, "first past the end is the last column");
        assert!(widths(&[], 1, 300.0, 10.0, 0.0).is_empty());
        assert_eq!(widths(&[4], 1, 300.0, 10.0, 0.0), vec![300.0]);
    }
}
