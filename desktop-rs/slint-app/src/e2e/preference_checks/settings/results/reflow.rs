//! Resizing can remove a selected delegate completely. Check both the
//! row that Slint recreates and the selection a keyboard user sees.
use super::*;
use crate::e2e::layout_proofs::setting_tint;
use slint::LogicalSize;
use std::{cell::RefCell, rc::Rc};

const EXPORT: &str = "pref-export";
const IMPORT: &str = "pref-import";
const SETTLE: Duration = Duration::from_millis(550);

fn result(w: &AppWindow, id: &str) -> Option<(Box2, Box2, Option<Box2>)> {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let item = descendant(&tree, &format!("setting-label:{id}"))?;
    let cell = owner(&item)?;
    let list = ancestors(cell.clone()).find(|p| p.downcast::<Flickable>().is_some())?;
    let data = super::super::row(w, id)?;
    let frame = area(&cell);
    let detail = if data.detail.is_empty() {
        None
    } else {
        let value = area(&label_item(&cell, &data.detail)?);
        if !frame.shows(Some(value), w.window().scale_factor()) {
            return None;
        }
        Some(value)
    };
    Some((frame, area(&list), detail))
}

pub(super) fn selected(w: &AppWindow, id: &str, width: f32, height: f32) {
    let scale = w.window().scale_factor();
    let size = w.window().size().to_logical(scale);
    let pair = result(w, id);
    if pair.is_none() {
        let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
        let title = descendant(&root, &format!("setting-label:{id}"));
        let frame = title.as_ref().and_then(owner);
        let offset = scroll_range(&root);
        eprintln!(
            "missing result {id} after reflow: title {:?}, row {:?}, offset {offset:?}, focus {}",
            title.as_ref().map(area),
            frame.as_ref().map(area),
            w.get_settings_focused(),
        );
    }
    check(
        (size.width - width).abs() <= 0.51
            && (size.height - height).abs() <= 0.51
            && w.get_settings_focused()
            && current(w) == id
            && pair.is_some_and(|(frame, list, detail)| {
                list.shows(Some(frame), scale)
                    && (id != EXPORT || detail.is_some())
                    && setting_tint(w, frame)
            }),
        &format!(
            "focused {id} is painted and complete in {size:?}, row/list/detail {pair:?}, current {:?}",
            current(w)
        ),
    );
}

fn scroll_range(tree: &ItemRc) -> Option<(f32, f32)> {
    let list = descendant(tree, "settings-list")?;
    let mut result = None;
    visit(&list, &mut |node| {
        if let Some(view) = node.downcast::<Flickable>() {
            let view = view.as_pin_ref();
            let limit = (view.content_height().get() - area(node).3).max(0.);
            result = Some((-view.content_y().get(), limit));
        }
        result.is_some()
    });
    result
}

// The virtual list revises its estimated offset as more rows are
// measured. Track a visible result by ID and its actual screen position.
#[derive(Debug)]
struct Anchor {
    id: slint::SharedString,
    title: slint::SharedString,
    top: f32,
}

fn scrolled_away(w: &AppWindow, id: &str, previous: Option<&Anchor>) -> Option<Anchor> {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let offset = scroll_range(&tree);
    let item = descendant(&tree, &format!("setting-label:{id}")).and_then(|title| {
        let frame = owner(&title)?;
        let list = ancestors(frame.clone()).find(|n| n.downcast::<Flickable>().is_some())?;
        Some((area(&frame), area(&list)))
    });
    let scale = w.window().scale_factor();
    let results = descendant(&tree, "settings-list");
    let anchor = w
        .get_setting_rows()
        .iter()
        .skip((w.get_setting_current() + 1).max(0) as usize)
        .filter(|row| previous.is_none_or(|old| old.id == row.id && old.title == row.label))
        .find_map(|row| {
            // Shortcut reference rows share an empty ID. Match their
            // displayed name as well so another shortcut cannot stand in.
            let title = label_item(results.as_ref()?, &row.label)?;
            let expected = format!("setting-label:{}", row.id);
            if crate::e2e::row_overlap_checks::id_of(&title).as_deref() != Some(expected.as_str()) {
                return None;
            }
            let list = ancestors(title.clone()).find(|p| p.downcast::<Flickable>().is_some())?;
            let viewport = area(&list);
            let label = area(&title);
            (title.is_visible() && viewport.shows(Some(label), scale)).then_some(Anchor {
                id: row.id,
                title: row.label,
                top: label.1 - viewport.1,
            })
        });
    check(
        w.get_settings_focused()
            && current(w) == id
            && offset.is_some_and(|(dy, _)| dy > 1.)
            && anchor.as_ref().is_some_and(|now| {
                previous.is_none_or(|old| (now.top - old.top).abs() * scale <= 1.)
            })
            && item.is_none_or(|(frame, list)| frame.bottom() <= list.1 + 1.),
        &format!(
            "manual scrolling leaves {id} above the list, offset {offset:?}, anchor {anchor:?}, previous {previous:?}, bounds {item:?}"
        ),
    );
    anchor
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    let dir = out.to_owned();
    let mut step = 0;
    let mut last = Duration::ZERO;
    let mut before = None;
    let mut scroll = None;
    stages.push((
        "reveal a result that left the viewport",
        Box::new(move |_, w, t| {
            if t - last < SETTLE {
                return false;
            }
            let window = w.window();
            match step {
                0 => {
                    selected(w, EXPORT, 760., 900.);
                    headless::press(Key::DownArrow);
                }
                1 => {
                    selected(w, IMPORT, 760., 900.);
                    before = result(w, IMPORT).map(|(r, list, _)| r.1 - list.1);
                    check(
                        result(w, EXPORT).is_some_and(|(r, _, _)| !setting_tint(w, r)),
                        "the previous result loses the selection",
                    );
                    let tree = ItemRc::new_root(WindowInner::from_pub(window).component());
                    check(
                        scroll_range(&tree).is_some_and(|(_, limit)| limit <= 1.),
                        "PageDown has nowhere to move in a fully visible list",
                    );
                    headless::press(Key::PageDown);
                    shot(&dir, "settings-import-tall");
                    window.set_size(LogicalSize::new(760., 200.));
                }
                2 => {
                    selected(w, IMPORT, 760., 200.);
                    check(
                        before
                            .zip(result(w, IMPORT))
                            .is_some_and(|(top, (_, list, _))| top > list.3 + 1.),
                        "the selected row started wholly below the new fold",
                    );
                    shot(&dir, "settings-import-short");
                    headless::press(Key::PageDown);
                    headless::press(Key::PageDown);
                }
                3 => {
                    scroll = scrolled_away(w, IMPORT, None);
                    shot(&dir, "settings-page");
                    window.set_size(LogicalSize::new(760., 226.));
                }
                4 => {
                    let _ = scrolled_away(w, IMPORT, scroll.as_ref());
                    shot(&dir, "settings-page-resized");
                    headless::press_with(&[Key::Shift], Key::Tab);
                }
                5 => {
                    shot(&dir, "settings-after-backtab");
                    selected(w, EXPORT, 760., 226.);
                    let Some((_, list, _)) = result(w, EXPORT) else {
                        return true;
                    };
                    headless::wheel(list.0 + list.2 / 2., list.1 + list.3 / 2., -480.);
                }
                6 => {
                    scroll = scrolled_away(w, EXPORT, None);
                    window.set_size(LogicalSize::new(780., 226.));
                }
                7 => {
                    let _ = scrolled_away(w, EXPORT, scroll.as_ref());
                    headless::press(Key::DownArrow);
                }
                8 => {
                    selected(w, IMPORT, 780., 226.);
                    headless::press(Key::UpArrow);
                }
                _ => {
                    selected(w, EXPORT, 780., 226.);
                    return true;
                }
            }
            last = t;
            step += 1;
            false
        }),
    ));
    // PageUp can return to the previous offset in the same turn that
    // Down starts revealing an offscreen row. It still owns the scroll.
    stages.push((
        "settle at the start of the result list",
        Box::new(|_, _, _| {
            headless::press(Key::Home);
            true
        }),
    ));
    stages.push((
        "interrupt a moving keyboard selection",
        Box::new(|_, w, t| {
            if t < SETTLE {
                return false;
            }
            let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
            check(
                scroll_range(&tree).is_some_and(|(dy, _)| dy.abs() < 1.),
                "Home settled at offset zero",
            );
            headless::press(Key::DownArrow);
            headless::press(Key::DownArrow);
            let moved = scroll_range(&tree);
            check(
                current(w) == IMPORT && moved.is_some_and(|(dy, _)| dy > 1. && dy < 118.),
                &format!("the new keyboard reveal shifted by less than one page {moved:?}"),
            );
            headless::press(Key::PageUp);
            true
        }),
    ));
    stages.push((
        "the explicit page wins",
        Box::new(|_, w, t| {
            if t < SETTLE {
                return false;
            }
            let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
            let offset = scroll_range(&tree);
            check(
                current(w) == IMPORT && offset.is_some_and(|(dy, _)| dy.abs() < 1.),
                &format!("PageUp stays at zero after settling {offset:?}"),
            );
            headless::press(Key::UpArrow);
            true
        }),
    ));
    // This is the last stage. Observe the two real UI dispatches without
    // exporting a settings file into the caller's home directory.
    stages.push((
        "activate Export by keyboard and path",
        Box::new(|_, w, t| {
            if t < SETTLE {
                return false;
            }
            let events = Rc::new(RefCell::new(Vec::new()));
            let capture = events.clone();
            w.on_setting_changed(move |id, delta| {
                capture.borrow_mut().push((id.to_string(), delta))
            });
            headless::press(Key::Return);
            check(
                events.borrow().as_slice() == [(EXPORT.to_string(), 0)],
                "Enter activates the focused Export action once",
            );
            if let Some((_, list, Some(path))) = result(w, EXPORT)
                && list.shows(Some(path), w.window().scale_factor())
            {
                headless::click(path.0 + path.2 / 2., path.1 + path.3 / 2.);
            }
            check(
                events.borrow().as_slice() == [(EXPORT.to_string(), 0), (EXPORT.to_string(), 0)],
                "a click on the path activates the same Export action once",
            );
            true
        }),
    ));
}
