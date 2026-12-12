//! Build an outline only on demand. The worker sees an immutable snapshot of
//! displayed text. Closing, changing versions or switching documents retires
//! the previous search even if the worker is still finishing a long match.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clarp_core::text::ReportFind;
use slint::{ComponentHandle, Model, ModelRc, SharedString};

use crate::ArtifactPanelBridge;

enum Block {
    Ordinary(i32, SharedString),
    Code(SharedString),
    Table(SharedString),
}

#[derive(Clone, Copy)]
struct Target {
    block: i32,
    line: i32,
    lines: i32,
}

struct Session {
    snapshot: Arc<Vec<Block>>,
    request: Arc<AtomicBool>,
    results: Option<Rc<Results>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.request.store(true, Ordering::Release);
    }
}

thread_local! {
    static SEARCH: RefCell<Option<Session>> = const { RefCell::new(None) };
}

pub(super) fn install(bridge: &ArtifactPanelBridge<'_>) {
    bridge.on_reader_toggle(|| {
        let Some(window) = crate::window() else {
            return;
        };
        let bridge = window.global::<ArtifactPanelBridge>();
        if bridge.get_reader_active() {
            hide(&bridge);
        } else {
            show(&bridge);
        }
    });
    bridge.on_reader_search(|text| {
        if let Some(window) = crate::window() {
            search(&window.global::<ArtifactPanelBridge>(), text);
        }
    });
    bridge.on_reader_choose(|index| {
        let Some(window) = crate::window() else {
            return;
        };
        let bridge = window.global::<ArtifactPanelBridge>();
        let target = SEARCH.with(|slot| {
            slot.borrow()
                .as_ref()?
                .results
                .as_ref()?
                .target(usize::try_from(index).ok()?)
        });
        if let Some(row) = target
            && bridge.get_reader_active()
            && !bridge.get_reader_busy()
            && (row.block as usize) < bridge.get_blocks().row_count()
        {
            bridge.set_reader_selected(index);
            bridge.set_reader_target(row.block);
            bridge.set_reader_line(row.line);
            bridge.set_reader_lines(row.lines);
            bridge.set_reader_jump(bridge.get_reader_jump().wrapping_add(1));
        }
    });
}

pub(super) fn reset(bridge: &ArtifactPanelBridge<'_>) {
    if !bridge.get_reader_active() {
        return;
    }
    SEARCH.with(|slot| {
        slot.borrow_mut().take();
    });
    bridge.set_reader_enter(0);
    bridge.set_reader_typing(false);
    bridge.set_reader_active(false);
    bridge.set_reader_busy(false);
    bridge.set_reader_results(ModelRc::default());
    bridge.set_reader_text(SharedString::new());
    bridge.set_reader_target(-1);
    bridge.set_reader_line(-1);
    bridge.set_reader_lines(0);
    bridge.set_reader_selected(-1);
}

pub(super) fn hide(bridge: &ArtifactPanelBridge<'_>) {
    reset(bridge);
    sync_embedded_page();
    bridge.set_focus_request(bridge.get_focus_request().wrapping_add(1));
}

/// Search the existing text projection without injecting the query into
/// a document's scripts. Hiding the child leaves its form and scroll intact.
fn sync_embedded_page() {
    if super::CURRENT_IS_HTML.with(|html| html.get())
        && let (Some(app), Some(window)) = (crate::app(), crate::window())
    {
        super::sync_webview(&app, &window);
    }
}

pub(super) fn show(bridge: &ArtifactPanelBridge<'_>) -> bool {
    if bridge.get_mode() != "report"
        || bridge.get_tab() != "preview"
        || bridge.get_aux_tab() != "canvas"
        || bridge.get_editing()
    {
        return false;
    }
    if !bridge.get_reader_active() {
        let blocks = bridge.get_blocks();
        if blocks.row_count() == 0 {
            return false;
        }
        let snapshot = blocks
            .iter()
            .map(|block| match block.kind.as_str() {
                "code" => Block::Code(block.text),
                "table" => Block::Table(block.source),
                "heading" => Block::Ordinary(block.level.max(1), block.text),
                _ => Block::Ordinary(0, block.text),
            })
            .collect();
        SEARCH.with(|slot| {
            *slot.borrow_mut() = Some(Session {
                snapshot: Arc::new(snapshot),
                request: Arc::new(AtomicBool::new(false)),
                results: None,
            })
        });
        bridge.set_reader_active(true);
        sync_embedded_page();
        search(bridge, SharedString::new());
    }
    bridge.set_reader_focus(bridge.get_reader_focus().wrapping_add(1));
    true
}

fn search(bridge: &ArtifactPanelBridge<'_>, text: SharedString) {
    let Some((snapshot, cancelled)) = SEARCH.with(|slot| {
        let mut slot = slot.borrow_mut();
        let state = slot.as_mut()?;
        state.request.store(true, Ordering::Release);
        state.request = Arc::new(AtomicBool::new(false));
        state.results = None;
        Some((state.snapshot.clone(), state.request.clone()))
    }) else {
        return;
    };
    bridge.set_reader_enter(0);
    bridge.set_reader_text(text.clone());
    bridge.set_reader_target(-1);
    bridge.set_reader_line(-1);
    bridge.set_reader_lines(0);
    bridge.set_reader_selected(-1);
    bridge.set_reader_results(ModelRc::default());
    bridge.set_reader_busy(true);
    crate::platform::runtime::handle().spawn_blocking(move || {
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let Some(results) = find(&snapshot, text.as_str(), &cancelled) else {
            return;
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else {
                return;
            };
            let bridge = window.global::<ArtifactPanelBridge>();
            if cancelled.load(Ordering::Acquire) || !bridge.get_reader_active() {
                return;
            }
            let count = i32::try_from(results.row_count()).unwrap_or(i32::MAX);
            let results = Rc::new(results);
            SEARCH.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.results = Some(results.clone());
                }
            });
            bridge.set_reader_results(ModelRc::from(results));
            bridge.set_reader_busy(false);
            let enter = bridge.get_reader_enter();
            if enter != 0 && count > 0 {
                bridge.invoke_reader_choose(if enter < 0 { count - 1 } else { 0 });
            } else {
                bridge.set_reader_enter(0);
            }
        });
    });
}

/// A long fence needs one line number and one byte offset per matching
/// line. Store neither the line nor a formatted label for each match.
struct Line {
    number: usize,
    at: usize,
}

enum Contents {
    Label(SharedString),
    Lines {
        body: SharedString,
        count: i32,
        hits: Vec<Line>,
    },
}

struct Group {
    first: usize,
    block: i32,
    contents: Contents,
}

#[derive(Default)]
struct Results {
    groups: Vec<Group>,
    total: usize,
}

impl Results {
    fn locate(&self, row: usize) -> Option<(&Group, usize)> {
        if row >= self.total {
            return None;
        }
        let index = self.groups.partition_point(|group| group.first <= row);
        let group = self.groups.get(index.checked_sub(1)?)?;
        Some((group, row - group.first))
    }

    fn target(&self, row: usize) -> Option<Target> {
        let (group, index) = self.locate(row)?;
        let (line, lines) = match &group.contents {
            Contents::Label(_) => (-1, 0),
            Contents::Lines { count, hits, .. } => {
                (hits.get(index)?.number.try_into().ok()?, *count)
            }
        };
        Some(Target {
            block: group.block,
            line,
            lines,
        })
    }
}

impl Model for Results {
    type Data = SharedString;

    fn row_count(&self) -> usize {
        self.total
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        let (group, index) = self.locate(row)?;
        match &group.contents {
            Contents::Label(label) => Some(label.clone()),
            Contents::Lines { body, hits, .. } => {
                let hit = hits.get(index)?;
                let label = ReportFind::line_excerpt(body.as_str(), hit.at)?;
                Some(format!("{} · {label}", hit.number + 1).into())
            }
        }
    }

    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        // Immutable. Each new query supplies a separate model.
        &()
    }
}

fn find(snapshot: &[Block], text: &str, cancelled: &AtomicBool) -> Option<Results> {
    let mut results = Results::default();
    let Some(query) = ReportFind::new(text) else {
        return Some(results);
    };
    let retired = || cancelled.load(Ordering::Relaxed);
    for (index, block) in snapshot.iter().enumerate() {
        if retired() {
            return None;
        }
        let contents = match block {
            Block::Ordinary(level, body) => {
                let Some(label) = query.excerpt(*level, body.as_str()) else {
                    continue;
                };
                Contents::Label(label.into())
            }
            Block::Code(body) | Block::Table(body) => {
                let mut hits = Vec::new();
                let lines = query.visit_lines(
                    body.as_str(),
                    matches!(block, Block::Table(_)),
                    retired,
                    |number, at| hits.push(Line { number, at }),
                )?;
                if hits.is_empty() {
                    continue;
                }
                Contents::Lines {
                    body: body.clone(),
                    count: i32::try_from(lines).unwrap_or(i32::MAX),
                    hits,
                }
            }
        };
        let first = results.total;
        results.total += match &contents {
            Contents::Label(_) => 1,
            Contents::Lines { hits, .. } => hits.len(),
        };
        results.groups.push(Group {
            first,
            block: index as i32,
            contents,
        });
    }
    Some(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_code_cannot_hide_later_rows_or_the_outline() {
        let snapshot = [
            Block::Code("match match\n".repeat(100_000).into()),
            Block::Table("| key |\n| --- |\n| match |\n| match |".into()),
            Block::Ordinary(2, "Match".into()),
        ];
        let cancelled = AtomicBool::new(false);
        let found = find(&snapshot, "match", &cancelled).unwrap();
        assert_eq!(found.groups.len(), 3);
        assert_eq!(found.row_count(), 100_003);
        assert_eq!(found.target(0).unwrap().lines, 100_000);
        assert_eq!(found.row_data(99_999).unwrap(), "100000 · match match");
        for (i, (block, line, label)) in [
            (1, 1, "2 · | match |"),
            (1, 2, "3 · | match |"),
            (2, -1, "Match"),
        ]
        .into_iter()
        .enumerate()
        {
            let row = 100_000 + i;
            let target = found.target(row).unwrap();
            assert_eq!((target.block, target.line), (block, line));
            assert_eq!(found.row_data(row).unwrap(), label);
        }
        assert!(found.target(100_003).is_none());
        assert!(found.row_data(usize::MAX).is_none());
        let outline = find(&snapshot, "", &cancelled).unwrap();
        assert_eq!(outline.row_count(), 1);
        assert_eq!(outline.row_data(0).unwrap(), "  Match");
        cancelled.store(true, Ordering::Release);
        assert!(find(&snapshot, "match", &cancelled).is_none());
    }
}
