//! Pane measurement, scrolling, focus routing, draft editing, and pane queries.

use std::rc::Rc;

use clarp_core::chat_key::ChatKey;
use slint::{Model, SharedString, VecModel};

use crate::{App, MessageRow, PaneView};

use super::*;

impl PaneState {
    // The persistent fork point belongs to the engine. This is only
    // the navigation cue and the associated keyboard target.
    pub(super) fn forget_mark(&mut self) -> bool {
        let had = !self.marked.1.is_empty();
        self.branch_mark = None;
        self.marked = Default::default();
        had
    }

    /// Reflow must not turn a setting change into an End key. Remember the
    /// top row before layout can replace the old measurements.
    fn keep_reading_row(&mut self) {
        let top = self.report.top;
        if self.view.shown && !self.report.follows && self.report.offset < 0.0
            && top >= 0 && (top as usize) < self.messages.row_count()
        {
            self.scroll_request += 1;
            self.scroll_kind = "preserve";
            self.scroll_amount = top as f32;
        }
    }
}

impl App {
    /// Brings every visible pane's scroll book up to its rows; true while rows
    /// remain to be measured. A pane busy elsewhere or in a hidden workspace
    /// tab is left for when it shows.
    pub fn measure_rows(&self) -> bool {
        let Ok(mut panes) = self.pane_state.try_borrow_mut() else { return true };
        let mut busy = false;
        for pane in panes.iter_mut() {
            if !pane.view.shown {
                continue;
            }
            busy |= pane.book.update_if_dirty(&pane.messages);
        }
        busy
    }

    /// A row the transcript measured off screen.
    pub fn row_measured(&self, pane: &str, batch: i32, id: &str, height: f32, width: f32) {
        let Ok(mut panes) = self.pane_state.try_borrow_mut() else { return };
        if let Some(pane) = panes.iter_mut().find(|p| p.id == pane) {
            pane.book.measured(batch, id, height, width);
            crate::scroll_book::measure_soon_after(pane.book.next_pause());
        }
    }

    /// A row the transcript drew.
    pub fn row_shown(&self, pane: &str, id: &str, height: f32, width: f32) {
        let Ok(mut panes) = self.pane_state.try_borrow_mut() else { return };
        crate::scroll_journal::event(pane, "height");
        if let Some(pane) = panes.iter_mut().find(|p| p.id == pane)
            && pane.book.shown(&pane.messages, id, height, width)
        {
            crate::scroll_book::measure_soon();
        }
    }

    /// A transcript's width or text size changed: its rows are measured again.
    pub fn relayout(&self, pane: &str) {
        let Ok(mut panes) = self.pane_state.try_borrow_mut() else { return };
        if let Some(pane) = panes.iter_mut().find(|p| p.id == pane) {
            pane.book.relayout();
            crate::scroll_book::measure_soon();
        }
    }

    /// The row `y` px down a pane's chat falls on.
    pub fn row_at(&self, pane: &str, y: f32) -> i32 {
        let Ok(panes) = self.pane_state.try_borrow() else { return 0 };
        panes.iter().find(|p| p.id == pane).map_or(0, |p| p.book.row_at(y) as i32)
    }

    /// The active chat's measured height of row `id`, and its rows measured
    /// and waiting (for the checks).
    pub fn measured_height(&self, id: &str) -> (Option<f32>, (usize, usize)) {
        let Some(index) = self.active_index() else { return (None, (0, 0)) };
        let panes = self.pane_state.borrow();
        (panes[index].book.height(id), panes[index].book.progress())
    }

    /// How long the active chat's last measuring pass took (for the checks).
    pub fn measuring_took(&self) -> Option<std::time::Duration> {
        let index = self.active_index()?;
        self.pane_state.borrow()[index].book.last_pass()
    }

    /// Index of the active pane in `pane_state`.
    pub fn active_index(&self) -> Option<usize> {
        let engine = self.engine.borrow();
        let active = engine.panes().active_pane_id();
        self.pane_state.borrow().iter().position(|p| p.id == active)
    }

    pub fn active_report(&self) -> Report {
        self.active_index().map(|i| self.pane_state.borrow()[i].report).unwrap_or_default()
    }

    /// Whether row `id` of pane `pane` trails a chat's messages: the Running
    /// box or another live-only row (author "live"), or a send still
    /// pending, failed or withdrawn (the layout-shift rule's trailing rows).
    pub fn row_trailing(&self, pane: &str, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        let Ok(panes) = self.pane_state.try_borrow() else { return false };
        panes.iter().find(|p| p.id == pane).is_some_and(|p| {
            let count = p.messages.row_count();
            (0..count)
                .rev()
                .filter_map(|i| p.messages.row_data(i))
                .find(|row| row.id == id)
                .is_some_and(|row| row.author == "live" || row.pending || row.failed || row.stopped)
        })
    }

    pub fn active_messages(&self) -> Option<Rc<VecModel<MessageRow>>> {
        self.active_index().map(|i| self.pane_state.borrow()[i].messages.clone())
    }

    pub fn keep_reading_rows(&self) {
        for pane in self.pane_state.borrow_mut().iter_mut() {
            pane.keep_reading_row();
        }
    }

    /// Rebuilds every transcript from scratch for changes outside the row
    /// cache and presentation key, such as a new interface language.
    pub fn rebuild_transcripts(&self) {
        self.chat_stash.borrow_mut().clear();
        for pane in self.pane_state.borrow_mut().iter_mut() {
            // Keep the mounted list and its row IDs. Emptying it briefly
            // exposes a false bottom before the new strings are measured.
            pane.keep_reading_row();
            pane.rows.clear();
            pane.presented_with = None;
            pane.cards.clear();
            pane.slots.clear();
            pane.has_shimmer = false;
            pane.has_clock_artifact = false;
            pane.has_images = false;
            pane.dirty_messages = !pane.view.shown;
            pane.last_live_shape = None;
            pane.had_live_error = false;
            pane.book.relayout();
        }
        crate::scroll_book::measure_soon();
    }

    /// Panes and transcript rows the window holds, for the memory line.
    pub fn memory_counters(&self) -> (usize, usize) {
        let panes = self.pane_state.borrow();
        (panes.len(), panes.iter().map(|p| p.messages.row_count()).sum())
    }

    /// Each pane's chat and composer text, in window model order.
    pub fn pane_drafts(&self) -> Vec<(String, String, String)> {
        self.pane_state.borrow().iter().map(|p| (p.id.clone(), p.view.session.to_string(), p.draft.clone())).collect()
    }

    /// What the active pane's composer holds.
    pub fn active_draft(&self) -> String {
        self.active_index().map(|i| self.pane_state.borrow()[i].draft.clone()).unwrap_or_default()
    }

    /// The chat whose pane draws the live row `key` (a Running box), the
    /// open chat first.
    pub fn session_showing(&self, key: &str) -> Option<Session> {
        let panes = self.pane_state.borrow();
        let has = |i: usize| panes[i].messages.iter().any(|r| r.live.key == key);
        let active = self.active_index().filter(|i| has(*i));
        active.or_else(|| (0..panes.len()).find(|i| has(*i))).map(|i| panes[i].session.clone())
    }

    /// The agent's chat pane `id` shows; None when there is no such pane.
    pub fn pane_session(&self, id: &str) -> Option<Session> {
        self.pane_state.borrow().iter().find(|p| p.id == id).map(|p| p.session.clone())
    }

    /// The active pane's agent chat: empty when it shows anything else.
    pub fn active_session(&self) -> Session {
        self.active_index().map(|i| self.pane_state.borrow()[i].session.clone()).unwrap_or_default()
    }

    /// Only a pane displaying this roster owner's transcript may read
    /// for it or suppress a foreground popup. Scroll position is separate.
    pub(crate) fn displays_chat(&self, session: &str) -> bool {
        let Some(i) = self.active_index() else {
            return false;
        };
        let panes = self.pane_state.borrow();
        let pane = &panes[i];
        if !pane.view.shown || pane.session != session {
            return false;
        }
        pane.presented_identity().is_some()
            && self.engine.borrow().transcript_identity(session) == pane.presented_identity()
    }

    pub fn active_id(&self) -> SharedString {
        self.engine.borrow().panes().active_pane_id().into()
    }

    pub fn active_view(&self) -> Option<PaneView> {
        self.active_index().map(|i| self.pane_state.borrow()[i].view.clone())
    }

    pub(super) fn bump(&self, apply: impl Fn(&mut PaneState)) {
        let Some(index) = self.active_index() else { return };
        let mut panes = self.pane_state.borrow_mut();
        apply(&mut panes[index]);
        let view = self.pane_view(&panes[index]);
        panes[index].view = view.clone();
        // The mounted pane may report focus as the new row is published.
        drop(panes);
        self.publish_pane(index, view);
    }

    /// An empty pane has a composer only while starting a new chat.
    pub fn focus_composer(&self) {
        if self.window.upgrade().is_some_and(|window| window.get_zen_active()) {
            self.focus_transcript();
            return;
        }
        let starting = crate::launch_view::is_instant_open();
        self.bump(|p| if p.content == Content::Empty && !starting { p.focus_transcript += 1 } else { p.focus_composer += 1 });
    }
    pub fn focus_transcript(&self) {
        self.bump(|p| p.focus_transcript += 1);
    }
    pub fn to_latest(&self) {
        self.bump(|p| p.to_latest += 1);
    }

    /// Scrolls pane `id` to the latest message after a send: always when
    /// `conversation/scrollOnSend` is on, or when the reader is already
    /// following the end (so their own message disarms any earlier reply hold
    /// and stays in view). When scrolled up with the setting off, the reader's
    /// scroll position stays pinned in place.
    pub fn scroll_after_send(&self, pane_id: &str) {
        let scroll_on_send = clarp_core::prefs::flag(self.engine.borrow().settings(), "scrollonsend");
        self.change_pane(pane_id, |pane| {
            if scroll_on_send || pane.report.follows {
                pane.to_latest += 1;
                true
            } else {
                false
            }
        });
    }

    /// Scrolls every pane currently showing `chat` after a send delivered
    /// without a pane id (such as voice dictation), applying the same rule as
    /// [`Self::scroll_after_send`].
    pub fn scroll_after_send_in(&self, chat: &ChatKey) {
        let scroll_on_send = clarp_core::prefs::flag(self.engine.borrow().settings(), "scrollonsend");
        let mut panes = self.pane_state.borrow_mut();
        for (index, pane) in panes.iter_mut().enumerate().filter(|(_, p)| p.content.chat() == Some(chat)) {
            if scroll_on_send || pane.report.follows {
                pane.to_latest += 1;
                let view = self.pane_view(pane);
                pane.view = view.clone();
                self.publish_pane(index, view);
            }
        }
    }

    /// The reader stops `session`'s turn (Stop, Ctrl+., a stalled turn's
    /// Stop). Every chat showing it hears so: what the stop settles (the
    /// partial answer, the line saying it was stopped) never moves the
    /// reader, who stays at the end if they were there (#846).
    pub fn stop_session(&self, session: &Session) {
        self.engine.borrow_mut().stop_session(session);
        if session.is_empty() {
            return;
        }
        let mut panes = self.pane_state.borrow_mut();
        for (index, pane) in panes.iter_mut().enumerate().filter(|(_, p)| p.session == *session) {
            pane.stopped += 1;
            let view = self.pane_view(pane);
            pane.view = view.clone();
            self.publish_pane(index, view);
        }
    }
    fn request_scroll(&self, kind: &'static str, amount: f32) {
        self.bump(|p| {
            p.scroll_request += 1;
            p.scroll_amount = amount;
            p.scroll_kind = kind;
        });
    }
    /// Scrolls the active transcript by `delta` px (down for positive).
    #[cfg(feature = "e2e")]
    pub fn scroll_by(&self, delta: f32) {
        self.request_scroll("pixels", delta);
    }
    /// A pixel adjustment that expires when the reader cancels card navigation.
    pub fn scroll_card_by(&self, delta: f32) {
        self.request_scroll("card", delta);
    }
    /// Scrolls the active transcript by `pages` of its height.
    pub fn scroll_pages(&self, pages: f32) {
        self.request_scroll("pages", pages);
    }
    /// Brings row `index` of the active transcript to the top of its view.
    pub fn scroll_to_row(&self, index: usize) {
        self.request_scroll("row", index as f32);
    }

    /// Brings row `index` of the active transcript into view by the rows'
    /// measured heights (`down`: its end to the bottom, when it fits).
    pub fn seek_row(&self, index: usize, down: bool) {
        self.bump(|p| {
            p.seek_request += 1;
            p.seek_index = index as i32;
            p.seek_down = down;
        });
    }

    /// Marks message `message_id` of `chat` in the active pane and
    /// brings it into view; false while the pane does not show it (yet).
    pub fn reveal_message(&self, chat: &ChatKey, message_id: &str, branch: Option<&clarp_core::branches::Source>) -> bool {
        let Some(index) = self.active_index() else { return false };
        let mut panes = self.pane_state.borrow_mut();
        let pane = &mut panes[index];
        if pane.content.chat() != Some(chat) {
            return false;
        }
        let Some(at) = pane.shown.iter().position(|s| s.0.message.id == message_id || s.3 == message_id) else { return false };
        let Some(row) = pane.messages.row_data(at) else { return false };
        if let Some(source) = branch
            && (row.id != source.message_id.as_str()
                || row.branch_revision.parse::<i64>().ok() != Some(source.message_revision))
        {
            return false;
        }
        pane.branch_mark = branch.cloned();
        pane.marked = (pane.content.clone(), row.id.to_string());
        // The old tail report no longer describes the viewport. The
        // transcript reports a fresh follow state after positioning.
        pane.report.follows = false;
        pane.reveal_request += 1;
        pane.reveal_index = at as i32;
        let view = self.pane_view(pane);
        pane.view = view.clone();
        self.publish_pane(index, view);
        true
    }

    /// Never let a late expiry clear a newer jump in this pane.
    pub fn clear_marked(&self, id: &str, request: Option<i32>) {
        self.change_pane(id, |pane| {
            request.is_none_or(|n| n == pane.reveal_request) && pane.forget_mark()
        });
    }

    /// Only collect the small hit-test keys, and only while a mark exists.
    pub fn marked_rows(&self) -> Vec<(String, String)> {
        self.pane_state.borrow().iter()
            .filter(|p| p.view.shown && !p.view.marked.is_empty())
            .map(|p| (p.id.clone(), p.view.marked.to_string()))
            .collect()
    }

    /// The active pane's temporary target for the Fork command.
    pub fn marked_row(&self) -> String {
        self.active_index().map(|i| self.pane_state.borrow()[i].view.marked.to_string()).unwrap_or_default()
    }

    /// Changes pane `id` and shows it again.
    pub fn with_pane<R>(&self, id: &str, change: impl FnOnce(&mut PaneState) -> R) -> Option<R> {
        let mut panes = self.pane_state.borrow_mut();
        let index = panes.iter().position(|p| p.id == id)?;
        let result = change(&mut panes[index]);
        let view = self.pane_view(&panes[index]);
        panes[index].view = view.clone();
        self.publish_pane(index, view);
        Some(result)
    }

    /// Changes pane `id`, and shows it again when `change` says it changed.
    pub fn change_pane(&self, id: &str, change: impl FnOnce(&mut PaneState) -> bool) {
        let mut panes = self.pane_state.borrow_mut();
        let Some(index) = panes.iter().position(|p| p.id == id) else { return };
        if change(&mut panes[index]) {
            let view = self.pane_view(&panes[index]);
            panes[index].view = view.clone();
            self.publish_pane(index, view);
        }
    }

    /// Puts `text` in pane `id`'s composer with the cursor at `cursor`
    /// (bytes), and in the chat's draft (and other panes on it).
    pub fn set_draft_at(&self, id: &str, text: &str, cursor: usize) {
        let Some(chat) = self.with_pane(id, |pane| {
            pane.draft = text.to_owned();
            pane.draft_set += 1;
            pane.draft_cursor = cursor as i32 + 1;
            pane.content.chat().cloned()
        }).flatten() else {
            return;
        };
        if crate::launch_view::is_instant_open() && self.active_id() == id {
            crate::launch_view::instant_written(text);
            return;
        }
        self.engine.borrow_mut().set_draft(&chat, text);
        self.replace_draft(&chat, text, Some(id));
    }

    /// Pane `id` stopped following a new reply with its first line at the
    /// top: the rest of it is below, which the jump-to-latest dot says.
    pub fn news_below(&self, id: &str) {
        let mut panes = self.pane_state.borrow_mut();
        let Some(index) = panes.iter().position(|p| p.id == id) else {
            return;
        };
        if panes[index].view.news {
            return;
        }
        panes[index].view.news = true;
        let view = self.pane_view(&panes[index]);
        panes[index].view = view.clone();
        if index < self.panes.row_count() {
            self.publish_pane(index, view);
        }
    }

    /// A pane's report, from its transcript and composer.
    /// A pane's report; true when more than where it is scrolled to (the
    /// offset, the top row) changed.
    pub fn reported(&self, id: &str, report: Report) -> bool {
        let mut panes = self.pane_state.borrow_mut();
        let Some(index) = panes.iter().position(|p| p.id == id) else {
            return true;
        };
        let old = std::mem::replace(&mut panes[index].report, report);
        if panes[index].has_images && (old.top != report.top || old.reading_the_end() != report.reading_the_end()) {
            crate::artifacts_view::picture_viewport_changed();
        }
        // Back at the end, the news is read.
        if report.reading_the_end() && panes[index].view.news {
            panes[index].view.news = false;
            let view = self.pane_view(&panes[index]);
            panes[index].view = view.clone();
            if index < self.panes.row_count() {
                self.publish_pane(index, view);
            }
        }
        Report { offset: report.offset, top: report.top, ..old } != report
    }

    /// Typing in one pane updates the chat's draft; other panes on the same
    /// chat show it too.
    pub fn draft_edited(&self, id: &str, text: &str) {
        let chat = {
            let mut panes = self.pane_state.borrow_mut();
            let Some(pane) = panes.iter_mut().find(|p| p.id == id) else { return };
            if pane.draft != text {
                pane.draft.clear();
                pane.draft.push_str(text);
            }
            pane.content.chat().cloned()
        };
        if crate::launch_view::is_instant_open() && self.active_id() == id {
            crate::launch_view::instant_written(text);
            return;
        }
        let Some(chat) = chat else { return };
        self.engine.borrow_mut().set_draft(&chat, text);
        self.replace_draft(&chat, text, Some(id));
    }

    /// Another Host has its own drafts for a chat of the same name, and some
    /// are forgotten: every composer shows the engine's again, and never sends
    /// another one.
    pub(crate) fn reload_drafts(&self) {
        let new_chat = crate::launch_view::is_instant_open().then(|| self.active_id());
        let mut panes = self.pane_state.borrow_mut();
        for index in 0..panes.len() {
            let pane = &mut panes[index];
            let Some(chat) = pane.content.chat() else { continue };
            if new_chat.as_deref() == Some(pane.id.as_str()) {
                continue;
            }
            let draft = self.engine.borrow().draft(chat);
            if pane.draft == draft {
                continue;
            }
            pane.draft = draft;
            pane.draft_set += 1;
            pane.draft_cursor = 0;
            pane.mention = None;
            pane.mention_dismissed = None;
            let view = self.pane_view(pane);
            pane.view = view.clone();
            self.publish_pane(index, view);
        }
    }

    /// Adds `text` below what is already written in `chat`.
    pub fn add_to_draft(&self, chat: &ChatKey, text: &str) {
        let next = clarp_presenter::mentions::add_below(&self.engine.borrow().draft(chat), text);
        self.engine.borrow_mut().set_draft(chat, &next);
        self.replace_draft(chat, &next, None);
    }

    /// Puts `text` in every composer on `chat` (but `except`). Typing
    /// (`except`, the pane typed in) changes only the other composers'
    /// text, through DraftMirror; otherwise their rows are replaced.
    pub fn replace_draft(&self, shown: impl Into<Content>, text: &str, except: Option<&str>) {
        let shown = shown.into();
        let mut panes = self.pane_state.borrow_mut();
        let mut mirrored = false;
        for index in 0..panes.len() {
            let pane = &mut panes[index];
            if pane.content != shown || Some(pane.id.as_str()) == except || pane.draft == text {
                continue;
            }
            pane.draft = text.to_owned();
            if let Some(except) = except {
                if !mirrored && let Some(window) = crate::window() {
                    use slint::ComponentHandle;
                    let mirror = window.global::<crate::DraftMirror>();
                    mirror.set_session(pane.view.session.clone());
                    mirror.set_except(except.into());
                    mirror.set_text(text.into());
                    mirror.set_set(mirror.get_set().wrapping_add(1));
                }
                mirrored = true;
                continue;
            }
            pane.draft_set += 1;
            let view = self.pane_view(pane);
            pane.view = view.clone();
            self.publish_pane(index, view);
        }
    }

    /// The agent's chat pane `id` shows: empty when it shows anything else.
    pub fn session_of(&self, id: &str) -> Session {
        self.pane_state.borrow().iter().find(|p| p.id == id).map(|p| p.session.clone()).unwrap_or_default()
    }

}
