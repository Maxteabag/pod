//! Walk the complete Settings picker without selecting or saving a new theme.
use super::*;
use crate::AppWindow;
use clarp_core::reading_theme;
use i_slint_core::{item_tree::ItemRc, items::Flickable, window::WindowInner};
use row_overlap_checks::rect as bounds;
use slint::platform::Key;

fn check_page(w: &AppWindow, first: usize, last: usize) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let rows = w.get_switcher_rows();
    for index in first..=last {
        let Some(row) = rows.row_data(index) else {
            check(false, &format!("missing theme at index {index}"));
            continue;
        };
        // The Settings row behind the picker repeats the current preset's
        // tagline. Locate the full name and font first, then stay in its row.
        let title = errorbar::label_item(&tree, &row.label);
        let line = title.as_ref().and_then(|item| {
            chrome_layout_checks::ancestors(item.clone())
                .take_while(|ancestor| ancestor.downcast::<Flickable>().is_none())
                .filter(ItemRc::is_root)
                .last()
        });
        let list = line.as_ref().and_then(|item| {
            chrome_layout_checks::ancestors(item.clone())
                .find(|ancestor| ancestor.downcast::<Flickable>().is_some())
        });
        let name = title.as_ref().map(bounds);
        let detail = line
            .as_ref()
            .and_then(|item| errorbar::label_bounds(item, &row.sample.tagline));
        let view = list.as_ref().map(bounds);
        check(
            row.sample.present
                && !row.sample.tagline.is_empty()
                && name.zip(detail).zip(view).is_some_and(|((n, t), v)| {
                    within(&n, &v) && within(&t, &v) && n.1 + n.3 <= t.1 + 1.
                }),
            &format!(
                "theme {index} {} name {name:?} and tagline {detail:?} fit in {view:?}",
                row.label
            ),
        );
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    let count = reading_theme::available().count();
    stages.push((
        "open Appearance",
        Box::new(|app, w, _| {
            crate::settings_view::open(app, w);
            w.invoke_settings_category_chosen("appearance".into());
            true
        }),
    ));
    stages.push((
        "open the theme picker",
        Box::new(|app, w, t| {
            if !w.get_settings_focused() || t < Duration::from_millis(350) {
                return false;
            }
            crate::commands::open_picker(app, w, "reading-theme");
            true
        }),
    ));
    stages.push((
        "first preset",
        Box::new(move |_, w, t| {
            if !w.get_switcher_open() || t < Duration::from_millis(350) {
                return false;
            }
            check(
                w.get_switcher_rows().row_count() == count,
                "all presets are listed",
            );
            w.invoke_switcher_moved(0);
            true
        }),
    ));
    // Three rows fit even with large UI text. Capture after each group
    // and check the bounds of every name and tagline against the live clip.
    for first in (0..count).step_by(3) {
        let last = (first + 2).min(count - 1);
        let out = out.to_owned();
        let mut since = None;
        stages.push((
            "reveal preset rows",
            Box::new(move |_, w, t| {
                let current = w.get_switcher_current();
                if current < last as i32 {
                    headless::press(Key::DownArrow);
                    return false;
                }
                if t - *since.get_or_insert(t) < Duration::from_millis(300) {
                    return false;
                }
                check(
                    current == last as i32,
                    "the requested preset has keyboard focus",
                );
                shot(&out, &format!("picker-{first:02}-{last:02}"));
                check_page(w, first, last);
                true
            }),
        ));
    }
    stages.push((
        "dismiss without applying",
        Box::new(|_, _, _| {
            headless::press(Key::Escape);
            true
        }),
    ));
    stages.push((
        "back in Appearance",
        Box::new(|_, w, _| {
            if w.get_switcher_open() || !w.get_settings_focused() {
                return false;
            }
            verify_theme("picker closed", &preset());
            check(
                w.get_settings_category() == "appearance",
                "Escape preserves the category",
            );
            true
        }),
    ));
}
