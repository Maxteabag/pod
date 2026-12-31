//! Sidebar row projection, window state synchronization, memory trimming, and
//! feature-gated UI refresh orchestration.

use clarp_engine::{Change, Engine};
use clarp_presenter::refresh::{
    compute_ancestor_chains, compute_compact_width, project_saved_hosts,
};
use slint::{ComponentHandle, Model, VecModel};

use crate::{
    App, AppWindow, ChatLook, ChatRow, ConnectionBridge, Motion, Palette, SavedHostRow,
    avatar_view, model_sync, perf, triage, view,
};

/// The saved Hosts as the connection page lists them, the one in use marked:
/// the six most recent, the one in use always among them.
fn saved_host_items(engine: &Engine) -> Vec<SavedHostRow> {
    project_saved_hosts(engine)
        .into_iter()
        .map(|host| SavedHostRow {
            url: host.url.into(),
            name: host.name.into(),
            current: host.current,
            managed: host.managed,
            org_name: host.org_name.into(),
        })
        .collect()
}

pub(crate) fn sync_saved_hosts(engine: &Engine, window: &AppWindow) {
    let rows = saved_host_items(engine);
    let conn = window.global::<ConnectionBridge>();
    model_sync::sync_model_rc(&conn.get_saved_hosts(), rows, |m| {
        conn.set_saved_hosts(m)
    });
}

/// The compact explorer's width computed in O(1) space.
fn compact_width(window: &AppWindow, chats: &[ChatRow], avatar: f32) -> f32 {
    let body_size = window.global::<Palette>().get_body_size();
    compute_compact_width(
        chats.iter().map(|c| (c.name.as_str(), c.queue)),
        body_size,
        avatar,
        window.global::<crate::Look>().get_unit(),
    )
}

/// Decides whether `explorer_compact_width` should update to `next`, returning
/// `Some(next)` only when the sidebar is not actively held (focused or hovered)
/// or before an initial width has been computed.
pub(super) fn resolve_compact_width(
    current: f32,
    next: f32,
    initialized: bool,
    held: bool,
) -> Option<f32> {
    if initialized && held {
        return None;
    }
    ((current - next).abs() >= 0.5).then_some(next)
}

impl App {
    /// Portrait-only refreshes replace images in place. Refit on an
    /// explicit size or compact mode change, even without a new roster.
    pub(crate) fn refit_compact_sidebar(&self, window: &AppWindow) {
        self.compact_width_initialized.set(false);
        if window.get_explorer_compact() && self.chats.row_count() > 0 {
            let chats: Vec<_> = self.chats.iter().collect();
            let width = compact_width(window, &chats, avatar_view::sizes(self).compact);
            if (window.get_explorer_compact_width() - width).abs() >= 0.5 {
                window.set_explorer_compact_width(width);
            }
            self.compact_width_initialized.set(true);
        }
    }

    /// The chat list again after something in teammates' chats changed, which
    /// no Host tells of.
    pub(crate) fn refresh_chat_list(&self, window: &AppWindow) {
        if self.rests(window) {
            let [_, rooms, archive] = self.lists_behind.get();
            self.lists_behind.set([true, rooms, archive]);
            return;
        }
        self.build_chat_list(window, &mut perf::Laps::new());
        self.show_selected_name(&self.engine.borrow(), window);
    }

    /// The window's title is the name of the open chat.
    pub(super) fn show_selected_name(&self, engine: &Engine, window: &AppWindow) {
        let teammate = engine.panes().active_chat().filter(|chat| chat.is_teammate());
        let name = match teammate {
            Some(chat) => self.people.borrow().person(chat).map(|person| person.name.to_owned()).unwrap_or_default(),
            None if engine.selected_session().is_empty() => String::new(),
            None => engine.chat_name(engine.selected_session()),
        };
        if window.get_selected_name() != name.as_str() {
            window.set_selected_name(name.into());
        }
    }

    pub(super) fn build_chat_list(&self, window: &AppWindow, laps: &mut perf::Laps) {
        let chats = self.chat_rows(&self.engine.borrow(), window);
        laps.lap("chat rows");
        let chats = self.with_portraits(window, chats, avatar_view::List::Chats);
        laps.lap("portraits");
        let sidebar_held = self.list_frozen.get() || window.get_sidebar_list_held();
        let width_initialized = self.compact_width_initialized.get();
        if !width_initialized || !sidebar_held {
            let next_width = compact_width(window, &chats, avatar_view::sizes(self).compact);
            if let Some(updated) =
                resolve_compact_width(window.get_explorer_compact_width(), next_width, width_initialized, sidebar_held)
            {
                window.set_explorer_compact_width(updated);
            }
            if !chats.is_empty() {
                self.compact_width_initialized.set(true);
            }
        }
        laps.lap("compact width");
        let chats = self.frozen_order(&self.chats, chats);
        let busy_indices: Vec<usize> =
            chats.iter().enumerate().filter_map(|(i, chat)| chat.busy.then_some(i)).collect();
        self.has_busy_chat.set(!busy_indices.is_empty());
        *self.busy_chat_indices.borrow_mut() = busy_indices;
        model_sync::sync_vec_model(&self.chats, chats);
        crate::explorer_nav::invalidate_cursor();
        laps.lap("set");
    }

    /// The chat list, through the same search/scope/nesting rules as the
    /// Qt sidebar (`clarp_core::sidebar`).
    pub(super) fn chat_rows(&self, engine: &Engine, window: &AppWindow) -> Vec<ChatRow> {
        use clarp_core::sidebar::{FilterInput, TreeInput};
        let mut laps = perf::Laps::new();
        let mut rows = engine.roster().sidebar_rows();
        let has_branches = engine.roster().agents().iter().any(|a| a.branch_from.is_some());
        laps.lap("roster rows");
        let trees: Vec<TreeInput> = rows.iter().map(TreeInput::from).collect();
        let mut sidebar = self.sidebar.borrow_mut();
        sidebar.query = window.get_query().to_string();
        sidebar.unread_only = window.get_scope() == "unread";
        laps.lap("inputs");
        sidebar.rebuild(&trees);
        laps.lap("sidebar rebuild");
        let selected = engine.selected_session();
        let brief = clarp_presenter::fleet_brief::Brief::read(engine.roster(), engine.attention_items());
        let watching = window.get_scope() == "watch";
        // A watch result must always lead directly to the actual worker,
        // even under a folded or already finished helper.
        let tree_active = sidebar.tree_active() && !watching;
        // Triage (Working, Needs you, Done, Snoozed): the top chats where
        // they stand, sub-agents left to their parents.
        let scope = window.get_scope().to_string();
        let pending = triage::pending(engine);
        let snoozes = triage::active_snoozes(engine, &rows);
        // The local filter changes only this list and its accessibility
        // descriptions. Acknowledging a reply still requires displaying it.
        clarp_presenter::triage::suppress_snoozed_unread(&mut rows, &snoozes);
        let teammates = crate::people_view::Teammates::read(self);
        let theirs = teammates.count();
        window.global::<crate::NavBridge>().set_unread(rows.iter().filter(|r| r.unread).count() as i32 + theirs.unread);
        let include = |row: &clarp_core::roster::AgentRow| {
            if watching { brief.watch.contains_key(row.session.as_str()) }
            else { triage::in_scope(&scope, row, &pending, snoozes.contains_key(&row.session)) }
        };
        let mut by_agent_id: std::collections::HashMap<&str, &clarp_core::roster::AgentRow> =
            std::collections::HashMap::with_capacity(rows.len());
        for row in &rows {
            by_agent_id.entry(row.agent_id.as_str()).or_insert(row);
        }
        let visible: Vec<&clarp_core::roster::AgentRow> = if sidebar.query.trim().is_empty() {
            let mut positioned: Vec<(usize, usize, &clarp_core::roster::AgentRow)> = rows
                .iter()
                .enumerate()
                .filter(|(_, row)| {
                    !(tree_active && sidebar.tree.hidden.contains(&row.session))
                        && !(sidebar.unread_only && !row.unread)
                        && include(row)
                })
                .map(|(i, row)| (sidebar.position(&row.session, i), i, row))
                .collect();
            positioned.sort_by_key(|(pos, i, _)| (*pos, *i));
            positioned.into_iter().map(|(_, _, row)| row).collect()
        } else {
            let filters: Vec<FilterInput> = rows
                .iter()
                .map(|r| FilterInput {
                    session: r.session.clone(),
                    unread: r.unread,
                    name: r.name.clone(),
                    backend: r.backend.clone(),
                    last_message: r.preview(),
                    working_directory: r.working_directory.clone(),
                })
                .collect();
            let by_session: std::collections::HashMap<&str, &clarp_core::roster::AgentRow> =
                rows.iter().map(|r| (r.session.as_str(), r)).collect();
            sidebar
                .visible(&trees, &filters)
                .into_iter()
                .filter_map(|session| by_session.get(session).copied())
                .filter(|row| include(row))
                .collect()
        };
        let (working, needs, snoozed) = triage::counts_from(&rows, &pending, &snoozes);
        let (needs, snoozed) = (needs + theirs.needs_you, snoozed + theirs.snoozed);
        if window.get_triage_working() != working {
            window.set_triage_working(working);
        }
        if window.get_triage_needs() != needs {
            window.set_triage_needs(needs);
        }
        if window.get_triage_snoozed() != snoozed {
            window.set_triage_snoozed(snoozed);
        }
        laps.lap("visible");
        // Compute parent-session chains once (borrowing `&str`) instead of
        // re-walking and cloning `Vec<String>` during both snooze partitioning
        // and helper folding.
        let ancestor_chains = compute_ancestor_chains(&rows, &by_agent_id);
        let mut visible = visible;
        visible.sort_by_key(|row| {
            let top = ancestor_chains.get(row.session.as_str()).and_then(|c| c.last().copied()).unwrap_or(&row.session);
            !engine.settings().boolean(&crate::control::actions::pin_key(engine, top), false)
        });
        if scope != "snoozed" && !snoozes.is_empty() {
            let put_off = |row: &&clarp_core::roster::AgentRow| {
                let top = ancestor_chains
                    .get(row.session.as_str())
                    .and_then(|c| c.last().copied())
                    .unwrap_or(row.session.as_str());
                snoozes.contains_key(top)
            };
            let (later, now): (Vec<_>, Vec<_>) = visible.into_iter().partition(put_off);
            visible = now.into_iter().chain(later).collect();
        }
        let unfolded_ref = self.unfolded.borrow();
        let selected_ancestors: &[&str] = ancestor_chains
            .get(selected.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let folded_selection = self.folded_selection.borrow();
        let is_unfolded = |session: &str| {
            unfolded_ref.contains(session) || (selected_ancestors.contains(&session) && !folded_selection.contains(session))
        };
        let queue: Vec<String> = engine
            .attention_queue()
            .into_iter()
            .filter(|s| !snoozes.contains_key(s))
            .collect();
        let story_rings = engine.story_ring_map();
        let queue_pos: std::collections::HashMap<&str, i32> = queue
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_str(), i as i32 + 1))
            .collect();
        laps.lap("queue");
        let mut folded_under: std::collections::HashMap<&str, i32> =
            std::collections::HashMap::new();
        let mut working_under: std::collections::HashMap<&str, i32> =
            std::collections::HashMap::new();
        let mut shown = Vec::with_capacity(visible.len());
        for row in &visible {
            let chain: &[&str] = if tree_active {
                ancestor_chains
                    .get(row.session.as_str())
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
            } else {
                &[]
            };
            if let Some(&first) = chain.first() {
                *folded_under.entry(first).or_default() += 1;
                if !clarp_core::sidebar::helper_finished(&row.helper_state, row.busy)
                    || sidebar.tree.active_above.contains(&row.session)
                {
                    *working_under.entry(first).or_default() += 1;
                }
            }
            if chain.iter().all(|a| is_unfolded(a)) {
                shown.push(*row);
            }
        }
        laps.lap("folding");
        let place = |row: &clarp_core::roster::AgentRow| {
            let top = ancestor_chains.get(row.session.as_str()).and_then(|c| c.last().copied()).unwrap_or(&row.session);
            clarp_presenter::people::Place {
                pinned: engine.settings().boolean(&crate::control::actions::pin_key(engine, top), false),
                snoozed: snoozes.contains_key(top),
                at_ms: engine.roster().activity(&row.session),
            }
        };
        // A chat and the helpers under it keep together.
        let mut families: Vec<(clarp_presenter::people::Place, Vec<ChatRow>)> = Vec::new();
        for (place, chat) in shown
            .into_iter()
            .map(|row| {
                let mut chat = crate::view::session_row(
                    engine,
                    row,
                    if tree_active { sidebar.depth(&row.session) } else { 0 },
                    selected,
                    engine.host_clock_offset_ms(&row.session),
                );
                chat.host = engine.host_badge(&row.session).into();
                if has_branches {
                    let (origin, branches) = engine.roster().branch_summary(&row.session);
                    if let Some(source) = origin {
                        let name = view::one_line(clarp_core::protocol::display_name(source));
                        // i18n: chat list, the source of an independent conversation
                        chat.fork_origin = clarp_core::tr!("Forked from {}", name).into();
                    } else if engine.roster().find(&row.session).is_some_and(|agent| {
                        agent.branch_from.is_some() && agent.role != "helper"
                            && agent.parent_agent_id.is_empty() && agent.moved_to.is_empty()
                    }) {
                        // i18n: the fork's original chat was switched or removed
                        chat.fork_origin = clarp_core::tr!("Fork, source unavailable").into();
                    }
                    if !chat.fork_origin.is_empty() {
                        chat.fork_tag = view::fork_tag(&row.session).into();
                    }
                    chat.fork_count = branches as i32;
                }
                if chat.watch.is_empty() && let Some(issue) = brief.watch.get(row.session.as_str()) {
                    chat.watch = issue.label().into();
                }
                chat.needs_decision = brief.ask.contains(row.session.as_str());
                chat.fold_count = folded_under.get(row.session.as_str()).copied().unwrap_or(0);
                (chat.running_helpers, chat.running_processes) = view::running_work(
                    &chat,
                    working_under.get(row.session.as_str()).copied().unwrap_or(0),
                );
                chat.queue = queue_pos.get(row.session.as_str()).copied().unwrap_or(0);
                let ring = story_rings.get(&row.session).copied().unwrap_or_default();
                chat.story_unseen = ring.has_unseen();
                chat.story_seen = ring.has_seen_only();
                #[cfg(feature = "e2e")]
                if crate::e2e::dense_fixture() {
                    chat.story_unseen = row.session == "rachel";
                    chat.story_seen = row.session == "mike";
                }
                chat.folded = !is_unfolded(&row.session);
                chat.snoozed = snoozes
                    .get(&row.session)
                    .cloned()
                    .unwrap_or_default()
                    .into();
                if let Some(line) = sidebar
                    .footers(&row.session)
                    .first()
                    // With only finished helpers the line stays while folded:
                    // it is what opens them.
                    .filter(|_| tree_active && (!chat.folded || chat.fold_count == 0
                        || !working_under.contains_key(row.session.as_str())))
                {
                    chat.done_parent = line.parent_agent_id.clone().into();
                    chat.done_count = line.count as i32;
                    chat.done_expanded = line.expanded && !(chat.folded && chat.fold_count > 0);
                }
                (place(row), chat)
            })
        {
            match families.last_mut() {
                Some((_, family)) if chat.depth > 0 => family.push(chat),
                _ => families.push((place, vec![chat])),
            }
        }
        drop(unfolded_ref);
        let theirs = teammates.rows(self, &scope, &sidebar.query);
        let chats = clarp_presenter::people::merge(families, theirs).into_iter().flatten().collect();
        laps.lap("rows");
        laps.done("chat rows");
        chats
    }

    /// Once a second: a working row's stamp is its turn's running time, so
    /// only those rows change (`view::start_turn_clock`).
    pub fn tick_turn_stamps(&self) {
        if let Some(window) = self.window.upgrade()
            && (!window.get_sidebar_visible()
                || !window.global::<ChatLook>().get_window_shown()
                || window.global::<Motion>().get_held())
        {
            return;
        }
        if !self.has_busy_chat.get() {
            return;
        }
        let Ok(engine) = self.engine.try_borrow() else {
            return;
        };
        let roster = engine.roster();
        let indices = self.busy_chat_indices.borrow();
        for &index in indices.iter() {
            let Some(mut chat) = self.chats.row_data(index) else {
                continue;
            };
            if !chat.busy {
                continue;
            }
            let Some(agent) = roster.find(chat.session.as_str()) else {
                continue;
            };
            let Some(stamp) = view::turn_stamp(agent.busy, agent.turn_started_at) else {
                continue;
            };
            if chat.stamp != stamp.as_str() {
                chat.stamp = stamp.into();
                self.chats.set_row_data(index, chat);
            }
        }
    }

    /// Every ten seconds (`view::start_turn_clock`): an agent that cannot
    /// answer counts its wait (#918), so only the rows and panes whose line
    /// changed are rewritten; nothing runs while no line shows.
    pub fn tick_availability(&self) {
        if let Some(window) = self.window.upgrade()
            && !window.global::<ChatLook>().get_window_shown()
        {
            return;
        }
        let Ok(engine) = self.engine.try_borrow() else {
            return;
        };
        let roster = engine.roster();
        for index in 0..self.chats.row_count() {
            let Some(mut chat) = self.chats.row_data(index) else {
                continue;
            };
            let clock = clarp_core::availability::Clock::now(
                engine.host_clock_offset_ms(chat.session.as_str()),
            );
            let waits = roster.availability(chat.session.as_str()).and_then(|a| clarp_core::availability::line(a, clock));
            let line = match waits {
                Some(line) => engine.tier_status(chat.session.as_str(), line),
                None if chat.stalled => {
                    let Some(since) = roster.find(chat.session.as_str()).and_then(clarp_core::stall::stop_offered) else {
                        continue;
                    };
                    clarp_core::stall::row_status(since, chrono::Utc::now().timestamp_millis())
                }
                None => continue,
            };
            // The row's one line is in `watch` when it is a warning.
            if !chat.watch.is_empty() {
                if chat.watch != line.as_str() {
                    chat.watch = line.into();
                    self.chats.set_row_data(index, chat);
                }
            } else if chat.activity != line.as_str() {
                chat.activity = line.into();
                self.chats.set_row_data(index, chat);
            }
        }
        drop(engine);
        self.tick_availability_lines();
    }

    /// Folds (`Some(false)`), unfolds (`Some(true)`) or toggles (`None`) the
    /// sub-agents under `session`.
    pub fn fold(&self, session: &str, open: Option<bool>) {
        let mut unfolded = self.unfolded.borrow_mut();
        let folded = self.chats.iter().find(|row| row.session == session).map_or(!unfolded.contains(session), |row| row.folded);
        let open = open.unwrap_or(folded);
        let changed = if open {
            self.folded_selection.borrow_mut().remove(session);
            unfolded.insert(session.to_owned()) || folded
        } else {
            if !folded {
                self.folded_selection.borrow_mut().insert(session.to_owned());
            }
            unfolded.remove(session) || !folded
        };
        drop(unfolded);
        if changed {
            self.refresh(&[Change::Roster]);
        }
    }

    fn portrait_for_session(&self, session: &str, logical: f32, images: &mut avatar_view::Rows) -> slint::Image {
        if let Some(teammate) = self.chat_named(session).filter(|chat| chat.is_teammate()) {
            return crate::people_view::portrait(self, &teammate, logical);
        }
        if let Some(pair) = session.strip_prefix("pair:") {
            let sessions: Vec<String> = {
                let engine = self.engine.borrow();
                pair.split(':')
                    .filter_map(|id| {
                        engine
                            .roster()
                            .find_by_agent_id(id)
                            .map(|a| a.session.clone())
                    })
                    .collect()
            };
            if let [first, second] = sessions.as_slice() {
                return avatar_view::row_portrait(self, &[first, second], logical, images);
            }
            return slint::Image::default();
        }
        avatar_view::row_portrait(self, &[session], logical, images)
    }

    /// Portraits for the chat list: an agent's own, a pair room's two
    /// agents' in one (from `pair:<agent>:<agent>`), at the explorer's size.
    pub(super) fn with_portraits(&self, window: &AppWindow, mut rows: Vec<ChatRow>, list: avatar_view::List) -> Vec<ChatRow> {
        let sizes = avatar_view::sizes(self);
        let logical = if window.get_explorer_compact() {
            sizes.compact
        } else {
            sizes.row
        };
        let mut images = avatar_view::Rows::default();
        for row in &mut rows {
            row.portrait = self.portrait_for_session(row.session.as_str(), logical, &mut images);
        }
        avatar_view::replace_rows(list, images);
        rows
    }

    /// Flips `selected` in place on the 1–2 affected sidebar chat rows when a
    /// pure `Change::Selection` fires. Returns `false` if the newly selected
    /// session is not currently shown (e.g. a folded sub-agent that needs its
    /// parent unfolded), signaling the caller to run a full `chat_rows` pass.
    pub(super) fn patch_selected_chat(&self, selected: &str) -> bool {
        let count = self.chats.row_count();
        if count == 0 {
            return false;
        }
        if !selected.is_empty() && !self.chats.iter().any(|r| r.session.as_str() == selected) {
            return false;
        }
        for index in 0..count {
            let Some(mut row) = self.chats.row_data(index) else {
                continue;
            };
            let want = !selected.is_empty() && row.session.as_str() == selected;
            if row.selected != want {
                row.selected = want;
                self.chats.set_row_data(index, row);
            }
        }
        true
    }

    /// In-place portrait update when only `Change::Avatars` fired: skips
    /// rebuilding the roster tree and triage state when only images decoded.
    pub(super) fn refresh_portraits(&self, window: &AppWindow, model: &VecModel<ChatRow>, list: avatar_view::List) {
        let count = model.row_count();
        let mut images = avatar_view::Rows::default();
        let sizes = avatar_view::sizes(self);
        let logical = if window.get_explorer_compact() {
            sizes.compact
        } else {
            sizes.row
        };
        for index in 0..count {
            let Some(mut row) = model.row_data(index) else {
                continue;
            };
            let next = self.portrait_for_session(row.session.as_str(), logical, &mut images);
            if row.portrait != next {
                row.portrait = next;
                model.set_row_data(index, row);
            }
        }
        avatar_view::replace_rows(list, images);
    }

    /// `rows` in the order `model` shows them while the list is held (the
    /// pointer over it or J/K in it), so nothing the reader is about to
    /// click or step to moves; new chats go at
    /// the end, a new sub-agent under its chat, and a removed one goes.
    pub(super) fn frozen_order(&self, model: &VecModel<ChatRow>, rows: Vec<ChatRow>) -> Vec<ChatRow> {
        if !self.list_frozen.get() {
            return rows;
        }
        let shown: Vec<String> = model.iter().map(|row| row.session.to_string()).collect();
        clarp_core::sidebar::keep_order(
            &shown,
            rows,
            |row| row.session.as_str(),
            |row| row.depth > 0,
        )
    }

}
