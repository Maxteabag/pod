//! Build an outline only on demand. The worker sees an immutable snapshot of
//! displayed text. Closing, changing versions or switching documents retires
//! the previous search even if the worker is still finishing a long match.

use crate::control::bindings::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clarp_core::text::ReportFind;
use slint::{ComponentHandle, Model, ModelRc, SharedString};

use super::pdf;
use crate::ArtifactPanelBridge;

mod text;

enum Snapshot {
    Report(Vec<Block>),
    Pdf(pdf::PreviewText),
    Text(text::Displayed),
}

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
    // Byte offsets in the mounted input (the draft or one projected diff row).
    start: i32,
    end: i32,
}

struct Session {
    snapshot: Arc<Snapshot>,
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
    bridge.bind_reader_toggle(|| {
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
    bridge.bind_reader_search(|text| {
        if let Some(window) = crate::window() {
            search(&window.global::<ArtifactPanelBridge>(), text);
        }
    });
    bridge.bind_reader_choose(|index| {
        let Some(window) = crate::window() else {
            return;
        };
        let bridge = window.global::<ArtifactPanelBridge>();
        sync(&bridge);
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
            && (row.block as usize) < target_count(&bridge)
        {
            bridge.set_reader_selected(index);
            bridge.set_reader_target(row.block);
            bridge.set_reader_line(row.line);
            bridge.set_reader_lines(row.lines);
            bridge.set_reader_start(row.start);
            bridge.set_reader_end(row.end);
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
    bridge.set_reader_unavailable(false);
    bridge.set_reader_text(SharedString::new());
    clear_results(bridge);
}

fn clear_results(bridge: &ArtifactPanelBridge<'_>) {
    bridge.set_reader_results(ModelRc::default());
    bridge.set_reader_target(-1);
    bridge.set_reader_line(-1);
    bridge.set_reader_lines(0);
    bridge.set_reader_start(-1);
    bridge.set_reader_end(-1);
    bridge.set_reader_selected(-1);
}

// Switching between Preview, Source and Diff can keep the same document,
// version and row count. Only the view that supplied the text owns the query.
pub(super) fn sync(bridge: &ArtifactPanelBridge<'_>) {
    if !bridge.get_reader_active() {
        return;
    }
    let kind = bridge.get_reader_kind();
    let current = SEARCH.with_borrow(|slot| {
        let Some(session) = slot else { return false };
        match session.snapshot.as_ref() {
            Snapshot::Report(_) => kind == "report",
            Snapshot::Pdf(_) => kind == "pdf",
            Snapshot::Text(view) => view.current(bridge, kind.as_str()),
        }
    });
    if !current {
        reset(bridge);
    }
}

pub(super) fn hide(bridge: &ArtifactPanelBridge<'_>) {
    reset(bridge);
    if bridge.get_reader_kind() == "report" {
        sync_embedded_page();
    }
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

// Revalidate the pairing, revision and selected file before using any PDF
// results, even ones already in memory. Validation can retire the reader.
fn target_count(bridge: &ArtifactPanelBridge<'_>) -> usize {
    match bridge.get_reader_kind().as_str() {
        "source" => 1,
        "diff" => bridge.get_version_diff_lines().row_count(),
        "report" => bridge.get_blocks().row_count(),
        "pdf" => {
            let Some(app) = crate::app() else { return 0 };
            pdf::validate(&app, bridge);
            bridge.get_pdf_pages().row_count()
        }
        _ => 0,
    }
}

pub(super) fn show(bridge: &ArtifactPanelBridge<'_>) -> bool {
    sync(bridge);
    if target_count(bridge) == 0 {
        return false;
    }
    if !bridge.get_reader_active() {
        let snapshot = match bridge.get_reader_kind().as_str() {
            "source" => Snapshot::Text(text::Displayed::Source(bridge.get_edit_text())),
            "diff" => {
                let Some(rows) = text::Displayed::diff(bridge) else {
                    return false;
                };
                Snapshot::Text(rows)
            }
            "pdf" => {
                let Some(text) = pdf::PreviewText::new() else {
                    return false;
                };
                Snapshot::Pdf(text)
            }
            "report" => Snapshot::Report(
                bridge
                    .get_blocks()
                    .iter()
                    .map(|block| match block.kind.as_str() {
                        "code" => Block::Code(block.text),
                        "table" => Block::Table(block.source),
                        "heading" => Block::Ordinary(block.level.max(1), block.text),
                        _ => Block::Ordinary(0, block.text),
                    })
                    .collect(),
            ),
            _ => return false,
        };
        SEARCH.with(|slot| {
            *slot.borrow_mut() = Some(Session {
                snapshot: Arc::new(snapshot),
                request: Arc::new(AtomicBool::new(false)),
                results: None,
            })
        });
        bridge.set_reader_active(true);
        if bridge.get_reader_kind() == "report" {
            sync_embedded_page();
        }
        search(bridge, SharedString::new());
    }
    bridge.set_reader_focus(bridge.get_reader_focus().wrapping_add(1));
    true
}

fn search(bridge: &ArtifactPanelBridge<'_>, text: SharedString) {
    sync(bridge);
    if !bridge.get_reader_active() {
        return;
    }
    // Coalesce edits behind one extraction/scan. The latest query wins.
    // Clearing the field always cancels immediately, even mid-extraction.
    let pending = bridge.get_reader_busy()
        && ((bridge.get_reader_plain() && !text.is_empty())
            || (bridge.get_mode() == "pdf" && !text.trim().is_empty()));
    bridge.set_reader_enter(0);
    bridge.set_reader_text(text);
    if pending {
        return;
    }
    SEARCH.with_borrow_mut(|slot| {
        let Some(state) = slot.as_mut() else { return };
        state.request.store(true, Ordering::Release);
        state.request = Arc::new(AtomicBool::new(false));
        state.results = None;
    });
    clear_results(bridge);
    bridge.set_reader_unavailable(false);
    if bridge.get_reader_plain() && bridge.get_reader_text().is_empty() {
        bridge.set_reader_busy(false);
        return;
    }
    bridge.set_reader_busy(true);
    run_query(bridge);
}

// Page one can already be mounted while the renderer works. Offer the
// mounted pages immediately, but wait for the final range before extracting.
pub(super) fn run_query(bridge: &ArtifactPanelBridge<'_>) {
    let count = target_count(bridge);
    let text = bridge.get_reader_text();
    if bridge.get_mode() == "pdf" {
        if count == 0 {
            return;
        }
        if text.trim().is_empty() {
            let pages = page_results((0..count).map(|i| (i, String::new())));
            publish(bridge, Some(pages));
            return;
        }
        if !bridge.get_pdf_status().is_empty() {
            return;
        }
    }
    let Some((snapshot, cancelled)) = SEARCH.with_borrow(|slot| {
        let state = slot.as_ref()?;
        Some((state.snapshot.clone(), state.request.clone()))
    }) else {
        return;
    };
    crate::platform::runtime::handle().spawn_blocking(move || {
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let results = match snapshot.as_ref() {
            Snapshot::Report(blocks) => find(blocks, text.as_str(), &cancelled),
            Snapshot::Pdf(pdf) => pdf.find(count, text.as_str(), &cancelled).map(page_results),
            Snapshot::Text(view) => view.find(text.as_str(), &cancelled),
        };
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else {
                return;
            };
            let bridge = window.global::<ArtifactPanelBridge>();
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            sync(&bridge);
            if !bridge.get_reader_active()
                || (bridge.get_mode() == "pdf" && target_count(&bridge) != count)
            {
                return;
            }
            if bridge.get_reader_text() != text {
                run_query(&bridge);
            } else {
                publish(&bridge, results);
            }
        });
    });
}

fn publish(bridge: &ArtifactPanelBridge<'_>, results: Option<Results>) {
    bridge.set_reader_unavailable(results.is_none());
    let results = Rc::new(results.unwrap_or_default());
    let count = i32::try_from(results.row_count()).unwrap_or(i32::MAX);
    SEARCH.with_borrow_mut(|slot| {
        if let Some(state) = slot {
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
}

fn page_results(rows: impl IntoIterator<Item = (usize, String)>) -> Results {
    let mut results = Results::default();
    for (index, excerpt) in rows {
        // i18n: PDF preview, page number in the contents or a search result
        let mut label = clarp_core::tr!("Page {}", index + 1);
        if !excerpt.is_empty() {
            label.push_str(clarp_core::text::list_comma());
            label.push_str(&excerpt);
        }
        results.push(index, Contents::Label(label.into()));
    }
    results
}

/// A long fence needs one line number and one byte offset per matching
/// line. Store neither the line nor a formatted label for each match.
struct Line {
    number: usize,
    at: usize,
}

enum Contents {
    Label(SharedString),
    Text(text::Matches),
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
    fn push(&mut self, block: usize, contents: Contents) {
        let first = self.total;
        self.total += match &contents {
            Contents::Label(_) => 1,
            Contents::Text(matches) => matches.len(),
            Contents::Lines { hits, .. } => hits.len(),
        };
        self.groups.push(Group {
            first,
            block: block as i32,
            contents,
        });
    }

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
            Contents::Text(matches) => return matches.target(index),
            Contents::Lines { count, hits, .. } => {
                (hits.get(index)?.number.try_into().ok()?, *count)
            }
        };
        Some(Target {
            block: group.block,
            line,
            lines,
            start: -1,
            end: -1,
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
            Contents::Text(matches) => matches.label(index),
            Contents::Lines { body, hits, .. } => {
                let hit = hits.get(index)?;
                let label = ReportFind::line_excerpt(body.as_str(), hit.at)?;
                Some(format!("{}: {label}", hit.number + 1).into())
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
        results.push(index, contents);
    }
    Some(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filtered_page_row_targets_its_original_preview_index() {
        let pages = page_results([(2, "first".into()), (39, "last".into())]);
        assert_eq!(pages.row_count(), 2);
        assert_eq!(pages.target(0).unwrap().block, 2);
        let last = pages.target(1).unwrap();
        assert_eq!((last.block, last.line, last.lines), (39, -1, 0));
        assert!(pages.row_data(1).unwrap().ends_with(", last"));
        assert!(pages.target(2).is_none());
    }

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
        assert_eq!(found.row_data(99_999).unwrap(), "100000: match match");
        for (i, (block, line, label)) in [
            (1, 1, "2: | match |"),
            (1, 2, "3: | match |"),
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
