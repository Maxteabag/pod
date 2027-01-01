//! Live ticking, picture decode refreshes, and workspace pane tree synchronization.

use clarp_core::chat_key::ChatKey;
use clarp_core::panes::PaneArea;
use clarp_engine::Change;
use slint::Model;

use crate::{App, AppWindow, PaneView, SplitView, WorkspaceTab};

use super::*;

impl PaneState {
    pub(crate) fn pictures_current(&self, engine: &clarp_engine::Engine) -> bool {
        self.view.shown && self.has_images && self.rows.images_current(engine, &self.session)
            && engine.panes().pane_layout().iter().any(|row| row.id == self.id && row.content == self.content)
    }

    pub(crate) fn picture_rows(&self) -> &[usize] {
        &self.rows.image_rows
    }

    /// The height book also retains these models across a chat switch.
    /// Clear their buffers before stashing or hiding the pane.
    pub(crate) fn release_picture_pixels(&self) {
        for &index in self.picture_rows() {
            let Some(row) = self.messages.row_data(index) else { continue };
            for block in row.blocks.iter().filter(|block| block.kind == "images") {
                for (at, mut item) in block.images.iter().enumerate() {
                    if item.loaded {
                        item.image = Default::default();
                        item.loaded = false;
                        block.images.set_row_data(at, item);
                    }
                }
            }
        }
    }
}

impl App {
    pub fn tick_live(&self) {
        // The panes start it again when they catch up.
        if self.window.upgrade().is_some_and(|window| self.rests(&window)) {
            crate::live_view::keep_ticking(false);
            return;
        }
        let mut running = false;
        let mut motion_changed = false;
        let mut stop_key_cache: Option<String> = None;
        let mut panes = self.pane_state.borrow_mut();
        for index in 0..panes.len() {
            let pane = &mut panes[index];
            if !pane.view.shown {
                pane.dirty_messages = true;
                continue;
            }
            let session = pane.session.clone();
            let engine = self.engine.borrow();
            let pane_ticking = crate::live_view::ticking(&engine, &session);
            running |= pane_ticking;
            if !pane_ticking
                && pane.view.live_status.row_count() == 0
                && !pane.view.live_busy
                && engine.live_view(&session).is_none()
            {
                continue;
            }
            let stop_ref = if engine.live_active(&session) {
                Some(stop_key_cache.get_or_insert_with(|| crate::live_view::stop_key(&engine)).as_str())
            } else {
                None
            };
            let (status, busy, key, state) = crate::live_view::status_with_stop_key(&engine, &session, stop_ref);
            let rows = engine.conversation(&session).map_or(&[][..], |c| c.rows());
            if let Some(live) = crate::live_view::present(&engine, &session, rows, &self.expanded.borrow()) {
                // A durable row in an entry's place is the chat's, not the clock's.
                for entry in live.entries.iter().filter(|e| e.row.is_empty()) {
                    // Live entries reside at the tail of `pane.shown`; scanning in reverse
                    // avoids O(N) head-to-tail scans across 1,000-row transcripts on every tick.
                    let Some(at) = pane.shown.iter().rposition(|s| s.3 == entry.key) else { continue };
                    let Some(prev_row) = pane.messages.row_data(at) else { continue };
                    // A row keeps its band of a work box (#727) as it ticks.
                    let edge = prev_row.work_box.clone();
                    let reached = crate::artifacts_view::reachable(&prev_row);
                    let signature = boxed_signature(&crate::live_view::signature(entry), &edge);
                    if pane.shown[at].2 == signature {
                        continue;
                    }
                    pane.shown[at].2 = signature;
                    // A running time ticking is not news.
                    if at + 1 == pane.shown.len() {
                        pane.tail = Some((entry.key.clone(), pane.shown[at].2.clone()));
                    }
                    let prev_shimmer = !prev_row.live.shimmer.is_empty();
                    let mut row = pane.rows.live_row(entry);
                    let next_shimmer = !row.live.shimmer.is_empty();
                    row.work_box = edge;
                    let nested_changed = crate::view::reuse_message_row_models(&prev_row, &mut row);
                    let same_height = !nested_changed && same_height_live_tick(&prev_row, &row);
                    let book_kept = same_height && pane.book.refresh_row_same_height(&row);
                    if !book_kept {
                        pane.book.mark_row_changed(&row);
                        crate::scroll_book::measure_soon();
                    }
                    if reached != crate::artifacts_view::reachable(&row) {
                        pane.has_cards.set(None);
                    }
                    pane.messages.set_row_data(at, row);
                    let had_shimmer = pane.has_shimmer;
                    if next_shimmer {
                        pane.has_shimmer = true;
                    } else if prev_shimmer {
                        pane.has_shimmer = (0..pane.messages.row_count()).any(|i| pane.messages.row_data(i).is_some_and(|r| !r.live.shimmer.is_empty()));
                    }
                    if pane.has_shimmer != had_shimmer {
                        motion_changed = true;
                    }
                    crate::scroll_journal::event(&pane.id, "live");
                }
            }
            drop(engine);
            let words = pane.view.live_status.clone();
            super::transcript::sync_live_status(&mut pane.view.live_status, status);
            if pane.view.live_status != words || pane.view.live_busy != busy || pane.view.live_state != state.as_str() || pane.view.live_stop_key != key.as_str() {
                motion_changed |= pane.view.live_busy != busy;
                pane.view.live_state = state.into();
                pane.view.live_busy = busy;
                pane.view.live_stop_key = key.into();
                let view = self.pane_view(pane);
                pane.view = view.clone();
                self.publish_pane(index, view);
            }
        }
        drop(panes);
        crate::playback::refresh_overlays(self);
        crate::live_view::keep_ticking(running);
        if motion_changed {
            crate::motion::sync_now();
        }
    }

    /// Check the engine's layout too. A focus callback can pump a queued
    /// rebind between the pointer press and opening the viewer.
    pub(crate) fn picture_row(&self, pane_id: &str, id: &str) -> Option<crate::MessageRow> {
        let engine = self.engine.borrow();
        let panes = self.pane_state.borrow();
        let pane = panes.iter().find(|pane| pane.id == pane_id)?;
        if !pane.pictures_current(&engine) { return None; }
        let at = pane.rows.image_rows.iter().copied().find(|&at| pane.shown.get(at).is_some_and(|row| row.3 == id))?;
        pane.messages.row_data(at).filter(|r| r.id == id)
    }

    pub(crate) fn active_picture_pairing(&self) -> Option<clarp_engine::MediaPairing> {
        let index = self.active_index()?;
        let panes = self.pane_state.borrow();
        let pane = &panes[index];
        let engine = self.engine.borrow();
        if !pane.view.shown || engine.panes().active_session() != pane.session
            || !pane.rows.images_current(&engine, &pane.session)
        {
            return None;
        }
        engine.transcript_image_pairing(&pane.session)
    }

    /// Brings the panes up to date with the engine after `changes`.
    pub fn refresh_panes(&self, window: &AppWindow, changes: &[Change]) {
        if changes == [Change::Media] && !self.pane_state.borrow().is_empty() {
            self.settle_inline_pictures(window);
            return;
        }
        let layout_changed = changes.iter().any(|c| matches!(c, Change::Panes | Change::Selection));
        let mut rebound = Vec::new();
        if layout_changed || self.pane_state.borrow().is_empty() {
            let (mut layout, active) = {
                let engine = self.engine.borrow();
                (engine.panes().view_layout(), engine.panes().active_pane_id().to_owned())
            };
            let mut old = std::mem::take(&mut *self.pane_state.borrow_mut());
            order_for_repeater(&mut layout, &old);
            let mut next = Vec::new();
            for row in &layout {
                let id = row.id.clone();
                let mut pane = match old.iter().position(|p| p.id == id) {
                    Some(index) => old.remove(index),
                    None => PaneState::new(&id),
                };
                if pane.content != row.content {
                    pane.forget_mark();
                    // Another chat: stash the previous chat's parsed rows and
                    // measured heights so switching back is instant, then
                    // restore any cached state for the newly selected session.
                    let previous = std::mem::replace(&mut pane.content, row.content.clone());
                    if previous.chat().is_some_and(ChatKey::is_teammate) {
                        pane.view = super::teammate::left(&pane.view);
                    }
                    pane.session = row.content.session();
                    let prev_count = pane.messages.row_count();
                    crate::scroll_journal::reset(&pane.id, "chat", prev_count);
                    if let Some(previous) = previous.chat() && prev_count > 0 {
                        if pane.has_images {
                            pane.release_picture_pixels();
                            pane.rows.release_images();
                        }
                        let stashed = StashedChat {
                            rows: std::mem::take(&mut pane.rows),
                            heights: pane.book.take_saved(),
                            cards: std::mem::take(&mut pane.cards),
                            identity: pane.presented_chat.take(),
                        };
                        self.chat_stash.borrow_mut().insert(previous.clone(), stashed);
                    } else {
                        pane.rows.clear();
                        pane.book.clear();
                    }
                    pane.presented_chat = None;
                    pane.cards.clear();
                    if let Some(restored) = row.content.chat().and_then(|chat| self.chat_stash.borrow_mut().remove(chat)) {
                        pane.rows = restored.rows;
                        pane.book.restore_saved(restored.heights);
                        pane.cards = restored.cards;
                        pane.presented_chat = restored.identity;
                    }
                    pane.shown.clear();
                    pane.tail = None;
                    pane.view.news = false;
                    pane.presented_with = None;
                    pane.slots.clear();
                    pane.messages.set_vec(Vec::new());
                    pane.has_cards.set(None);
                    pane.has_shimmer = false;
                    pane.has_clock_artifact = false;
                    pane.has_images = false;
                    pane.dirty_messages = false;
                    pane.dirty_chrome = false;
                    pane.last_live_shape = None;
                    pane.had_live_error = false;
                    pane.draft = row.content.chat().map(|chat| self.engine.borrow().draft(chat)).unwrap_or_default();
                    pane.draft_set += 1;
                    pane.draft_cursor = 0;
                    pane.mention = None;
                    pane.mention_dismissed = None;
                    pane.to_latest += 1;
                    rebound.push(id.clone());
                }
                let view = &mut pane.view;
                view.session = self.text_of(&row.content);
                view.x = row.x as f32;
                view.y = row.y as f32;
                view.width = row.width as f32;
                view.height = row.height as f32;
                view.shown = row.shown;
                view.active = id == active;
                next.push(pane);
            }
            *self.pane_state.borrow_mut() = next;
            let engine = self.engine.borrow();
            let splits: Vec<SplitView> = engine
                .panes()
                .split_layout()
                .iter()
                .map(|s| SplitView {
                    id: text(s, "id").into(),
                    vertical: text(s, "direction") == "vertical",
                    x: number(s, "x"),
                    y: number(s, "y"),
                    width: number(s, "width"),
                    height: number(s, "height"),
                    ratio: number(s, "ratio"),
                })
                .collect();
            crate::model_sync::sync_model_rc(&window.get_splits(), splits, |m| window.set_splits(m));
            let active_workspace = engine.panes().active_workspace().to_owned();
            let tabs: Vec<WorkspaceTab> = engine
                .panes()
                .workspaces()
                .iter()
                .map(|w| WorkspaceTab { id: text(w, "id").into(), name: text(w, "name").into(), active: text(w, "id") == active_workspace })
                .collect();
            let workspace_bar = self.prefs.borrow().workspace_bar;
            if window.get_workspace_bar() != workspace_bar {
                window.set_workspace_bar(workspace_bar);
            }
            crate::model_sync::sync_model_rc(&window.get_workspaces(), tabs, |m| window.set_workspaces(m));
            let warning = engine.panes().workspace_save_warning();
            if window.get_save_warning() != warning {
                window.set_save_warning(warning.into());
            }
        }
        if changes.contains(&Change::Endpoint) {
            self.reload_drafts();
        }
        // Only cross-pane data mutations rebuild every pane's header/composer;
        // pure pane focus or selection switches only rebuild panes whose
        // session actually changed (`fresh`) or had deferred chrome updates.
        let everything = changes.iter().any(|c| matches!(c, Change::Preferences | Change::Roster | Change::Profile | Change::ServerInfo | Change::LoadedSkills));
        let resting = self.rests(window);
        let mut panes = std::mem::take(&mut *self.pane_state.borrow_mut());
        let mut sync_pictures = layout_changed || changes.iter().any(|c| matches!(c, Change::Roster | Change::Connection | Change::Updates));
        for pane in &mut panes {
            let session = pane.session.clone();
            if pane.content == Content::Artifact {
                pane.view = self.pane_view(pane);
                continue;
            }
            if let Some(chat) = pane.content.chat().filter(|chat| chat.is_teammate()).cloned() {
                let cards = changes.contains(&Change::Updates) && !pane.cards.is_empty();
                let due = super::teammate::Due { opened: rebound.contains(&pane.id), chrome: everything, rows: cards };
                self.teammate_pane(pane, &chat, due, resting);
                continue;
            }
            let presentation = self.presentation_key(&session);
            let fresh = rebound.contains(&pane.id);
            // A preference re-presents a transcript only when one its rows
            // depend on changed (the theme, voice and the rest do not).
            // The roster brings the Host's chat view (#702).
            let preference = changes.iter().any(|c| matches!(c, Change::Preferences | Change::Roster)) && pane.presented_with != Some(presentation);
            let identity_changed = changes.iter().any(|c| matches!(c, Change::Roster))
                && self.engine.borrow().transcript_identity(&session) != pane.presented_identity();
            if identity_changed || !pane.view.shown {
                pane.forget_mark();
            }
            let rebound_images = (pane.has_images || pane.rows.has_uploads)
                && !pane.rows.images_current(&self.engine.borrow(), &session);
            let full_conv = fresh
                || identity_changed
                || rebound_images
                || preference
                || pane.dirty_messages
                || changes.iter().any(|c| matches!(c, Change::Narrator | Change::Updates) || matches!(c, Change::Conversation(s) if *s == session));
            // A read that brought nothing new leaves the rows as they are.
            let history_read = changes.iter().any(|c| matches!(c, Change::HistoryRead(s) if *s == session));
            let live_only = !full_conv && changes.iter().any(|c| matches!(c, Change::Live(s) if *s == session));
            let composer = fresh
                || everything
                || pane.dirty_chrome
                || changes.iter().any(|c| matches!(c, Change::Composer(s) | Change::Live(s) | Change::Stopped(s) | Change::Queue(s) if *s == session))
                || (!pane.view.stop_notice.is_empty() && changes.iter().any(|c| matches!(c, Change::Conversation(s) if *s == session)));
            let avatar_only = !(composer || everything) && changes.iter().any(|c| matches!(c, Change::Avatars));
            // Hidden workspace tab panes defer work until the user switches back
            // to their workspace tab (`pane.view.shown` becomes true).
            if !pane.view.shown {
                if pane.has_images && !pane.rows.image_rows.is_empty() {
                    pane.release_picture_pixels();
                    pane.rows.release_images();
                    pane.dirty_messages = true;
                    sync_pictures = true;
                }
                if full_conv || history_read || live_only {
                    pane.dirty_messages = true;
                }
                if composer || everything || avatar_only || changes.contains(&Change::HostDown) {
                    pane.dirty_chrome = true;
                }
                pane.view = self.pane_view(pane);
                continue;
            }
            // No one sees the rows: they are built once, in `catch_up`.
            if resting && (full_conv || live_only) && !(fresh || identity_changed || rebound_images) {
                pane.dirty_messages = true;
            } else if full_conv || (live_only && !self.try_fast_live_update(pane)) {
                let had_images = pane.has_images;
                // Slint and the height cache can still hold a reference to
                // the old rows after replacement. Strip their images while
                // the previous index still identifies those rows.
                if rebound_images {
                    pane.release_picture_pixels();
                }
                self.messages(pane);
                sync_pictures |= had_images || pane.has_images;
            } else if history_read && !pane.dirty_messages {
                self.fill_conversation(pane, pane.fill.0 != Content::Empty);
            }
            // A portrait made since: the header's avatar takes it.
            if avatar_only {
                pane.view.portrait = self.header_portrait(&session);
            }
            if composer || everything {
                pane.dirty_chrome = false;
                let engine = self.engine.borrow();
                let mut view = pane.view.clone();
                self.header(&engine, &mut view, &session);
                Self::composer(&engine, &mut view, &session);
                drop(engine);
                view.portrait = self.header_portrait(&session);
                pane.view = view;
            }
            if fresh || everything || changes.iter().any(|c| matches!(c, Change::Updates | Change::Roster | Change::Avatars | Change::Publications)) {
                let engine = self.engine.borrow();
                let janitor = engine.roster().find(&session).is_some_and(|row| row.janitor);
                if janitor || pane.view.janitor {
                    pane.view.janitor = janitor;
                    let questions = engine.janitor_questions(&session).iter()
                        .filter_map(serde_json::Value::as_object)
                        .map(|item| crate::updates_view::attention_view(&engine,
                            clarp_presenter::updates::project_attention(&*engine, item), true, pane.view.portrait.clone()))
                        .collect();
                    crate::model_sync::sync_nested_model_rc(&mut pane.view.questions, questions);
                }
            }
            if composer || everything || changes.contains(&Change::HostDown) { crate::host_down_view::pane(&self.engine.borrow(), &mut pane.view, &session); }
            if full_conv || history_read || live_only || composer || changes.contains(&Change::Connection) {
                let engine = self.engine.borrow();
                pane.view.branch_ready = engine.branch_ready(&session);
                pane.view.history_offered = engine.history_offered(&session);
                // A fork can be waiting for its first viewport read before
                // it even has a chat model. Use the ordinary loading and
                // retry UI throughout, never an empty chat suggestion.
                let chat = engine.conversation(&session);
                let waiting = pane.messages.row_count() == 0
                    && engine.roster().find(&session).is_some_and(|agent| agent.branch_from.is_some())
                    && engine.log_waiting(&session);
                pane.view.loading_messages = waiting || chat.is_some_and(|c| c.loading());
                pane.view.messages_failed = !pane.view.loading_messages && chat.is_some_and(|c| c.history_failed());
                // A search ring created by a jump is tied to the same row
                // as the persistent fork marker. A new chat or reused ID
                // must not inherit the highlight or its keyboard action.
                if let Some(mark) = &pane.branch_mark
                    && (pane.marked.0 != pane.content
                        || !engine.showing_branch_point(&pane.id, &session, mark)
                        || engine.conversation(&session).is_none_or(|chat| {
                            chat.conversation_id() != mark.conversation_id
                                || clarp_core::branches::exact(chat.rows(), &mark.message_id, mark.message_revision).is_none()
                        }))
                {
                    pane.forget_mark();
                }
            }
            pane.view = self.pane_view(pane);
        }
        let running = panes.iter().any(|p| p.view.shown && crate::live_view::ticking(&self.engine.borrow(), &p.session));
        crate::live_view::keep_ticking(running && !resting);
        let views: Vec<PaneView> = panes.iter().map(|p| p.view.clone()).collect();
        *self.pane_state.borrow_mut() = panes;
        // Survivors stay in order and new panes follow them. Remove only
        // closed rows so surviving Slint elements keep their scroll and focus.
        let count = views.len();
        for (index, view) in views.into_iter().enumerate() {
            while self.panes.row_data(index).is_some_and(|row| row.id != view.id) {
                self.panes.remove(index);
            }
            match self.panes.row_data(index) {
                None => self.panes.push(view),
                Some(row) if row != view => self.panes.set_row_data(index, view),
                _ => {}
            }
        }
        while self.panes.row_count() > count {
            self.panes.remove(count);
        }
        crate::chat_menu::sync_owner(self, window);
        if sync_pictures {
            self.sync_pictures(window);
        } else if changes.contains(&Change::Media) {
            self.settle_inline_pictures(window);
        }
        if let Some(window) = crate::window() && crate::artifact_panel::is_open(&window) {
            crate::artifact_panel::sync_aux_tabs(self, &window);
            if layout_changed {
                crate::artifact_panel::sync_webview(self, &window);
            }
        }
    }
}

/// view_layout lists the active workspace first. Keep the repeater's stable
/// order instead: focus, draft and live updates write by pane_state index.
/// A different order overwrites a sibling's row with a duplicate pane.
fn order_for_repeater(layout: &mut [PaneArea], old: &[PaneState]) {
    layout.sort_by_cached_key(|row| old.iter().position(|p| p.id == row.id).unwrap_or(usize::MAX));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_counting_status_line_leaves_the_pane_unchanged() {
        use super::super::transcript::sync_live_status;
        let mut view = PaneView::default();
        sync_live_status(&mut view.live_status, "Running a command, 0:01".into());
        let shown = view.clone();
        sync_live_status(&mut view.live_status, "Running a command, 0:02".into());
        assert!(view == shown, "the pane is not published again");
        assert_eq!(shown.live_status.row_data(0).as_deref(), Some("Running a command, 0:02"), "its words count on");
        sync_live_status(&mut view.live_status, String::new());
        assert_eq!(shown.live_status.row_count(), 0);
    }

    #[test]
    fn split_keeps_hidden_rows_and_appends_new_pane() {
        let old = ["main", "second", "left"].map(PaneState::new);
        let mut layout = ["left", "right", "main", "second"].map(|id| PaneArea {
            id: id.into(),
            content: Content::Empty,
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            shown: true,
        });
        order_for_repeater(&mut layout, &old);
        assert_eq!(layout.map(|row| row.id), ["main", "second", "left", "right"]);
    }
}
