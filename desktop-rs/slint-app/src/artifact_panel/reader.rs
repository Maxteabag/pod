//! Build an outline only on demand. The worker sees an immutable snapshot of
//! displayed text. Closing, changing versions or switching documents retires
//! the previous search even if the worker is still finishing a long match.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clarp_core::text::ReportFind;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::ArtifactPanelBridge;

struct Session {
    snapshot: Arc<Vec<(i32, SharedString)>>,
    request: Arc<AtomicBool>,
    rows: Vec<i32>,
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
        let target = SEARCH.with(|slot| slot.borrow().as_ref()?.rows.get(index as usize).copied());
        if let Some(row) = target
            && bridge.get_reader_active()
            && !bridge.get_reader_busy()
            && (row as usize) < bridge.get_blocks().row_count()
        {
            bridge.set_reader_selected(index);
            bridge.set_reader_target(row);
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
            .map(|block| {
                let level = if block.kind == "heading" {
                    block.level.max(1)
                } else {
                    0
                };
                let text = if block.kind == "table" {
                    block.source
                } else {
                    block.text
                };
                (level, text)
            })
            .collect();
        SEARCH.with(|slot| {
            *slot.borrow_mut() = Some(Session {
                snapshot: Arc::new(snapshot),
                request: Arc::new(AtomicBool::new(false)),
                rows: Vec::new(),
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
        state.rows.clear();
        Some((state.snapshot.clone(), state.request.clone()))
    }) else {
        return;
    };
    bridge.set_reader_enter(0);
    bridge.set_reader_text(text.clone());
    bridge.set_reader_target(-1);
    bridge.set_reader_selected(-1);
    bridge.set_reader_results(ModelRc::default());
    bridge.set_reader_busy(true);
    crate::platform::runtime::handle().spawn_blocking(move || {
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let mut rows = Vec::new();
        let mut labels = Vec::new();
        if let Some(query) = ReportFind::new(text.as_str()) {
            for (index, (level, body)) in snapshot.iter().enumerate() {
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(label) = query.excerpt(*level, body.as_str()) {
                    rows.push(index as i32);
                    labels.push(SharedString::from(label));
                }
            }
        }
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else {
                return;
            };
            let bridge = window.global::<ArtifactPanelBridge>();
            if cancelled.load(Ordering::Acquire) || !bridge.get_reader_active() {
                return;
            }
            SEARCH.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.rows = rows;
                }
            });
            let count = labels.len() as i32;
            bridge.set_reader_results(ModelRc::new(VecModel::from(labels)));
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
