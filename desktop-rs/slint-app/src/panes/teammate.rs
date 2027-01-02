//! A teammate's chat in a pane. Its rows, header and composer are those of an
//! agent's chat. What fills them comes from the organization, and everything
//! that only an agent has is absent.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::OrgKey;
use clarp_engine::people::PeopleChange;
use clarp_presenter::artifact_panel::{Citation, extract_citations};
use clarp_presenter::people::{Beside, Standing, answering, call_line, call_row, rows as written, status};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString};

use super::{PaneState, PresentationKey, open_days, row_signature};
use crate::artifacts_view;
use crate::call_view::recording;
use crate::view::{self, Shown, sync_rows};
use crate::{App, AppWindow, Attachment, MessageRow, PaneView, people_view};

/// What of a pane has to be drawn again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Due {
    /// The chat was put in the pane just now.
    pub opened: bool,
    pub rows: bool,
    /// The header and the composer.
    pub chrome: bool,
}

impl Due {
    fn of(chat: &ChatKey, changes: &[PeopleChange]) -> Self {
        let ChatKey::Teammate { org, user } = chat else { return Self::default() };
        changes.iter().fold(Self::default(), |due, change| match change {
            PeopleChange::Conversation(changed) if changed == chat => Self { rows: true, ..due },
            PeopleChange::Attached(changed) if changed == chat => Self { chrome: true, ..due },
            PeopleChange::Person(changed) if changed == chat => Self { rows: true, chrome: true, ..due },
            // An organization can have been left, and its people with it.
            PeopleChange::Account => Self { rows: true, chrome: true, ..due },
            PeopleChange::Chats => Self { chrome: true, ..due },
            PeopleChange::Picture(of, whose) if of == org && whose == user => Self { chrome: true, ..due },
            _ => due,
        })
    }
}

impl App {
    /// What the window calls `chat`.
    pub(crate) fn name_for(&self, chat: &ChatKey) -> String {
        self.handles.borrow_mut().text(chat)
    }

    /// What the window calls the chat that is active.
    pub(crate) fn selected_text(&self) -> String {
        let engine = self.engine.borrow();
        engine.active_teammate().map_or_else(|| engine.selected_session().to_string(), |chat| self.name_for(chat))
    }

    /// Whether the active pane shows the chat with this teammate.
    pub(crate) fn displays_teammate(&self, chat: &ChatKey) -> bool {
        self.active_index().is_some_and(|index| {
            let pane = &self.pane_state.borrow()[index];
            pane.view.shown && pane.content.chat() == Some(chat)
        })
    }

    /// Brings the panes that show a teammate's chat up to date after `changes`.
    pub(crate) fn refresh_teammates(&self, window: &AppWindow, changes: &[PeopleChange]) {
        let resting = self.rests(window);
        let mut panes = std::mem::take(&mut *self.pane_state.borrow_mut());
        let (mut changed, mut moves) = (Vec::new(), false);
        for (index, pane) in panes.iter_mut().enumerate() {
            let Some(chat) = pane.content.chat().filter(|chat| chat.is_teammate()).cloned() else { continue };
            let due = Due::of(&chat, changes);
            if due != Due::default() {
                let worked = pane.view.working;
                self.teammate_pane(pane, &chat, due, resting);
                moves |= pane.view.working != worked;
                changed.push((index, pane.view.clone()));
            }
        }
        *self.pane_state.borrow_mut() = panes;
        if !changed.is_empty() {
            artifacts_view::wake_tracking();
            artifacts_view::sync_clock(self);
        }
        for (index, view) in changed {
            if self.rendered_pane(index, &view.id).is_some_and(|(_, drawn)| drawn != view) {
                self.publish_pane(index, view);
            }
        }
        if moves {
            crate::motion::sync(self, window);
        }
    }

    pub(super) fn teammate_pane(&self, pane: &mut PaneState, chat: &ChatKey, due: Due, resting: bool) {
        let rows = due.opened || due.rows || pane.dirty_messages || pane.presented_with != Some(self.written_with());
        let chrome = due.opened || due.chrome || pane.dirty_chrome;
        if !pane.view.shown {
            pane.dirty_messages |= rows;
            pane.dirty_chrome |= chrome;
            pane.view = self.pane_view(pane);
            return;
        }
        if due.opened || self.people.borrow().talk(chat).is_none() {
            self.people.borrow_mut().open(chat);
        }
        // Nobody sees the rows: they are made once, when somebody does.
        if rows && resting && !due.opened {
            pane.dirty_messages = true;
        } else if rows {
            self.teammate_rows(pane, chat);
        }
        if chrome {
            self.teammate_chrome(pane, chat);
        }
        pane.view = self.pane_view(pane);
    }

    /// What the rows depend on among the preferences: the clock.
    fn written_with(&self) -> PresentationKey {
        let clock = self.prefs.borrow().timestamps.then(|| (crate::look::clock_key(), chrono::Local::now().date_naive()));
        (0, false, clock, false, (false, false, false))
    }

    fn teammate_rows(&self, pane: &mut PaneState, chat: &ChatKey) {
        let ChatKey::Teammate { org, .. } = chat else { return };
        crate::perf::transcript_presented();
        pane.dirty_messages = false;
        let reformat = pane.presented_with.is_none();
        pane.presented_with = Some(self.written_with());
        let stamps = self.prefs.borrow().timestamps;
        let mut things = self.shared_with_rows(org, chat);
        let people = self.people.borrow();
        let mut presented = Vec::new();
        let talk = people.talk(chat);
        // Nothing is left of an organization that was left.
        if let Some((person, talk)) = people.person(chat).zip(talk) {
            let beside = Beside { name: person.name, chat: person.chat, me: person.organization.me(), my_name: person.organization.my_name(), organization: &person.organization.name, calls: people.calls_in(chat) };
            presented = written(talk, &beside, |id| people.artifact(chat, id).map(|artifact| artifact.title.as_str()));
            pane.view.several_speakers = talk.several_speakers();
            pane.view.loading_messages = talk.conversation().loading();
            pane.view.messages_failed = !pane.view.loading_messages && talk.conversation().history_failed();
        } else {
            (pane.view.several_speakers, pane.view.loading_messages, pane.view.messages_failed) = (false, false, false);
        }
        let highlight = crate::find_view::highlight(&pane.id, &pane.view.session);
        let lit: HashSet<String> = highlight.iter().flat_map(|highlight| {
            presented.iter().filter(|row| crate::find_view::row_matches(&row.message, &highlight.terms)).map(|row| row.message.id.clone())
        }).collect();
        let lit_key = highlight.as_ref().map(|highlight| {
            format!("{}{}", highlight.terms.join(" "), if highlight.visible { highlight.open.as_str() } else { "" })
        }).unwrap_or_default();
        let built = pane.rows.rows(&presented, false, &self.expanded.borrow(), "", None, highlight.as_ref().map(|highlight| (highlight, &lit)));

        let cursor = self.artifact_cursor.borrow().clone();
        self.show_card_cursor(&cursor);
        let engine = self.engine.borrow();
        let make_cards = artifacts_view::plain_cards(self, &engine, Some(&cursor));
        let keeps_copies = people.keeps_copies(chat);
        let recorded: HashSet<String> = people.calls_in(chat).iter().filter(|call| recording::can_go(&people, call)).map(call_row).collect();
        // A chat opened again: cards that changed while it was away have
        // another height than the one kept with them.
        let returned = pane.shown.is_empty();
        let (now, mut unsent, mut kept) = (Instant::now(), HashMap::new(), HashMap::new());
        let (mut fresh, mut rows) = (Vec::<Shown>::with_capacity(built.len()), Vec::<MessageRow>::with_capacity(built.len()));
        for (row, mut shown) in presented.into_iter().zip(built) {
            let id = row.message.id.clone();
            if !stamps {
                shown.stamp = SharedString::new();
            }
            shown.no_saving = !keeps_copies;
            shown.recorded = recorded.contains(&id);
            if shown.pending {
                let since = pane.unsent.get(&id).copied();
                let first = since.unwrap_or(now);
                unsent.insert(id.clone(), first);
                match view::send_status_due(now.duration_since(first)) {
                    Ok(()) => shown.status_due = true,
                    Err(left) if since.is_none() => people_view::again_in(left, PeopleChange::Conversation(chat.clone())),
                    Err(_) => {}
                }
            }
            let things = things.remove(id.as_str()).unwrap_or_default();
            let model = pane.cards.remove(&id);
            if !things.is_empty() || model.is_some() {
                let model = model.unwrap_or_default();
                if artifacts_view::update_cards(&model, make_cards(&things)) && returned {
                    pane.book.invalidate(&id);
                }
                shown.artifacts = ModelRc::from(model.clone());
                kept.insert(id.clone(), model);
            }
            let signature = row_signature(&things, &shown, None, pane.rows.image_revision, &lit, &lit_key);
            fresh.push((row, false, signature, id));
            rows.push(shown);
        }
        drop(make_cards);
        drop((engine, people));
        (pane.cards, pane.unsent) = (kept, unsent);
        if stamps {
            open_days(&mut fresh, &mut rows, &chrono::Local::now());
        }
        cite(pane, &fresh);
        pane.rows.keep_live(&HashSet::new());
        (pane.last_live_shape, pane.had_live_error, pane.has_shimmer) = (None, false, false);
        pane.has_clock_artifact = rows.iter().any(|row| row.artifacts.iter().any(|card| card.kind == "countdown" || card.media_started >= 0));
        pane.rows.image_rows.clear();
        pane.rows.image_rows.extend(rows.iter().enumerate().filter_map(|(at, row)| row.blocks.iter().any(|block| block.kind == "images").then_some(at)));
        pane.has_images = !pane.rows.image_rows.is_empty();
        let (removed, inserted, updated) = sync_rows(&pane.messages, &mut pane.shown, fresh, rows, reformat, |id| pane.book.invalidate(id));
        pane.has_cards.set(None);
        pane.record_tail();
        if removed + inserted + updated > 0 {
            pane.book.mark_rows_changed();
            crate::scroll_journal::event(&pane.id, &format!("rows -{removed} +{inserted} ~{updated}"));
        }
        crate::scroll_book::measure_soon();
    }

    /// The cards of what was shared with each message of `chat`, as it is now.
    fn shared_with_rows(&self, org: &OrgKey, chat: &ChatKey) -> HashMap<String, Vec<Value>> {
        let shared: Vec<(String, String)> = {
            let people = self.people.borrow();
            let Some((person, talk)) = people.person(chat).zip(people.talk(chat)) else { return HashMap::new() };
            let me = person.organization.me();
            let said = talk.artifacts().map(|(row, id)| (row.to_owned(), id.to_owned()));
            // What was said in a call hangs under the call.
            let spoken = people.calls_in(chat).iter().filter_map(|call| Some((call_row(call), call_line(call, me)?.artifact?)));
            said.chain(spoken).collect()
        };
        let mut cards = HashMap::<String, Vec<Value>>::new();
        for (row, id) in shared {
            if let Some(card) = people_view::rows::card(self, org, &id) {
                artifacts_view::settle_shared(self, &people_view::things::name(org, &id));
                cards.entry(row).or_default().push(card);
            }
        }
        cards
    }

    /// Pictures in a text show the keyboard's place from the bridge.
    fn show_card_cursor(&self, cursor: &str) {
        let Some(window) = self.window.upgrade() else { return };
        let bridge = window.global::<crate::ArtifactBridge>();
        if bridge.get_cursor() != cursor {
            bridge.set_cursor(cursor.into());
        }
        let tile = artifacts_view::tile();
        if bridge.get_tile() != tile {
            bridge.set_tile(tile);
        }
    }

    fn teammate_chrome(&self, pane: &mut PaneState, chat: &ChatKey) {
        pane.dirty_chrome = false;
        let portrait = self.teammate_portrait(chat);
        let people = self.people.borrow();
        let mut view = own(&pane.view);
        if let Some(person) = people.person(chat) {
            let standing = Standing::of(&person, Instant::now());
            let said = status(&standing);
            view.name = person.name.into();
            view.initial = view::initial(person.name);
            view.portrait = portrait;
            view.availability = said.text.into();
            view.quiet_status = !said.trouble;
            view.can_send = person.writable;
            view.can_call = people.can_call(chat);
            view.at_work = answering(&people.answering(chat)).into();
            view.working = !view.at_work.is_empty();
            if let Some(left) = standing.settles_in() {
                people_view::again_in(left, PeopleChange::Chats);
            }
        }
        let name = pane.view.session.clone();
        let files: Vec<Attachment> = people.attached(chat).map(|file| people_view::chip(file, &name)).collect();
        crate::model_sync::sync_nested_model_rc(&mut view.attachments, files);
        view.artifact_count = i32::try_from(people.shared(chat).count()).unwrap_or(i32::MAX);
        pane.view = view;
    }

    /// The person's picture as large as the list draws it.
    fn teammate_portrait(&self, chat: &ChatKey) -> slint::Image {
        let sizes = crate::avatar_view::sizes(self);
        let compact = self.window.upgrade().is_some_and(|window| window.get_explorer_compact());
        people_view::portrait(self, chat, if compact { sizes.compact } else { sizes.row })
    }
}

/// What belongs to the pane itself, and nothing of the chat it showed before.
fn own(view: &PaneView) -> PaneView {
    let view = view.clone();
    PaneView {
        no_agent: true,
        id: view.id,
        session: view.session,
        x: view.x,
        y: view.y,
        width: view.width,
        height: view.height,
        shown: view.shown,
        active: view.active,
        messages: view.messages,
        measure: view.measure,
        before: view.before,
        news: view.news,
        attachments: view.attachments,
        mentions: view.mentions,
        several_speakers: view.several_speakers,
        loading_messages: view.loading_messages,
        messages_failed: view.messages_failed,
        transcribing: view.transcribing,
        recording: view.recording,
        live_transcript: view.live_transcript,
        playing: view.playing,
        ..PaneView::default()
    }
}

/// What is left of it for the chat that comes next: how a person is drawn is
/// nothing that an agent's chat would change back.
pub(super) fn left(view: &PaneView) -> PaneView {
    PaneView { no_agent: false, several_speakers: false, loading_messages: false, messages_failed: false, ..own(view) }
}

/// The addresses a message names. A file it names is one on the computer of
/// whoever wrote it, and none here.
fn sources(text: &str) -> Vec<Citation> {
    let mut sources = extract_citations(text);
    sources.retain(|source| source.target.starts_with("https://") || source.target.starts_with("http://"));
    sources
}

/// The addresses the messages name, for the numbers in the text and the list
/// of sources.
fn cite(pane: &PaneState, rows: &[Shown]) {
    let named = rows.iter().filter(|(row, ..)| row.message.role == "assistant" && (row.body.contains("http://") || row.body.contains("https://")));
    let entries: Vec<_> = named
        .map(|(row, ..)| (row.message.id.clone(), sources(&row.body)))
        .filter(|(_, sources)| !sources.is_empty())
        .collect();
    if crate::artifact_panel::update_pane_citations(&pane.id, entries) && let Some(window) = crate::window() {
        let bridge = window.global::<crate::BlockBridge>();
        bridge.set_sources_rev(bridge.get_sources_rev().wrapping_add(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::chat_key::UserId;
    use clarp_core::org_client::OrgKey;

    fn chat(org: &str, user: &str) -> ChatKey {
        ChatKey::Teammate { org: OrgKey::new(org, "https://pod.example.test"), user: UserId::new(user).unwrap() }
    }

    #[test]
    fn only_what_happened_in_a_chat_draws_its_pane_again() {
        let bob = chat("org-alpha", "usr_bob");
        let elsewhere = [chat("org-beta", "usr_bob"), chat("org-alpha", "usr_carol")];
        for other in elsewhere {
            let ChatKey::Teammate { org, user } = other.clone() else { unreachable!() };
            let changes = [
                PeopleChange::Conversation(other.clone()), PeopleChange::Person(other.clone()), PeopleChange::Attached(other),
                PeopleChange::Picture(org, user), PeopleChange::Found, PeopleChange::Hits,
            ];
            assert_eq!(Due::of(&bob, &changes), Due::default());
        }
        assert_eq!(Due::of(&bob, &[PeopleChange::Conversation(bob.clone())]), Due { rows: true, ..Due::default() });
        assert_eq!(Due::of(&bob, &[PeopleChange::Attached(bob.clone())]), Due { chrome: true, ..Due::default() });
        assert_eq!(Due::of(&bob, &[PeopleChange::Found, PeopleChange::Account]), Due { rows: true, chrome: true, opened: false });
    }

    #[test]
    fn a_file_a_teammate_names_is_none_on_this_computer() {
        let named = sources("See [the plan](https://alpha.example.test/plan), [notes](file:///etc/hostname) and file:///etc/hosts");
        let targets: Vec<_> = named.iter().map(|source| source.target.as_str()).collect();
        assert_eq!(targets, ["https://alpha.example.test/plan"]);
    }

    #[test]
    fn nothing_of_the_agent_that_was_in_the_pane_stays_there() {
        let agent = PaneView {
            id: "main".into(), session: "teammate:3".into(), width: 0.5, shown: true, active: true, news: true,
            name: "Rachel".into(), backend: "claude".into(), model: "opus".into(), effort: "high".into(), busy: true,
            queued: 3, queue_paused: true, meter: "21K / 1M".into(), quota_notice: "Used up".into(), stop_notice: "Stopped".into(),
            branches_offered: true, history_offered: true, view_switch: true, down_shown: true, read_only_host: "studio".into(),
            workspace_label: "clarp".into(), skills_count: 9, moving: "Moving".into(), stall: "Stalled".into(), chip_count: 2,
            ..PaneView::default()
        };
        let left = own(&agent);
        let wanted = PaneView {
            id: "main".into(), session: "teammate:3".into(), width: 0.5, shown: true, active: true, news: true, no_agent: true,
            ..PaneView::default()
        };
        assert!(left == wanted);
    }

    #[test]
    fn nothing_of_a_teammate_stays_for_the_agent_that_comes_after() {
        let person = PaneView {
            id: "main".into(), session: "teammate:3".into(), width: 0.5, shown: true, active: true, no_agent: true,
            name: "bob".into(), can_call: true, several_speakers: true, quiet_status: true, availability: "Away".into(),
            loading_messages: true, messages_failed: true, artifact_count: 4, working: true, at_work: "An agent is answering".into(),
            ..PaneView::default()
        };
        let wanted = PaneView { id: "main".into(), session: "teammate:3".into(), width: 0.5, shown: true, active: true, ..PaneView::default() };
        assert!(super::left(&person) == wanted);
    }
}
