//! What members share: the list, and the artifact that is open. The list is
//! this page's own. What is open is read by the source that the chats have,
//! too, and opens in the same viewers and players.

use crate::control::bindings::*;
use clarp_core::org_client::{
    Act, OrgArtifactChange, OrgArtifactDetail, OrgArtifactSummary, OrgKey, OrgPublishArtifact, artifact_row, media_id,
};
use clarp_core::tr;
use clarp_engine::people::PeopleChange;
use slint::{ComponentHandle, SharedString};

use crate::people_view::{rows, things};
use crate::share_view::{self, Signs};
use crate::{App, AppWindow, MessageBlock, OrgArtifactItem, OrgBridge, artifacts_view, model_sync};

use super::{
    OrgState, STATE, ask_sign_in, cards, client_to, current_client, day_and_time, media, pictures, set_busy, set_error,
    set_status, workspace,
};

/// The audience and the words a list was asked for.
pub(super) type Filter = (String, String);

/// What happened to an artifact while it was being read again.
#[derive(Default)]
pub(super) struct Reading {
    /// It changed, so it is read once more.
    changed: bool,
    /// The member's access to it ended, so the answer from before is not taken.
    ended: bool,
}

impl OrgState {
    /// What the member may read is another matter now. Lists on their way may
    /// have been made before that.
    fn access_moved(&mut self) {
        self.artifacts_outdated = self.artifacts_asked;
    }

    /// Whether list `number`, which has come now, has to be asked for again.
    fn outdated(&self, number: u64, filter: &Filter) -> bool {
        number <= self.artifacts_outdated && number >= self.artifacts_taken && self.artifacts_filter.as_ref() == Some(filter)
    }

    /// The member may not read this one any more.
    fn end_artifact(&mut self, id: &str) {
        self.access_moved();
        self.artifacts.retain(|a| a.artifact_id != id);
        if let Some(reading) = self.artifacts_reading.get_mut(id) {
            reading.ended = true;
        }
    }

    /// Takes the answer about one artifact that was read again. True when it
    /// has to be read once more.
    fn take_reading(&mut self, id: &str, now: Option<&OrgArtifactSummary>) -> bool {
        let Some(reading) = self.artifacts_reading.remove(id) else { return false };
        if let Some(now) = now.filter(|_| !reading.ended) {
            self.take_artifact(now);
        }
        reading.changed
    }

    /// Takes a list that was read. Answers overtake each other, and an artifact
    /// may have changed again while this one was on its way.
    fn take_artifacts(&mut self, number: u64, filter: &Filter, mut list: Vec<OrgArtifactSummary>) -> bool {
        if number < self.artifacts_taken || self.artifacts_filter.as_ref() != Some(filter) {
            return false;
        }
        self.artifacts_taken = number;
        for row in &mut list {
            let known = self.artifacts.iter().find(|a| a.artifact_id == row.artifact_id);
            if let Some(newer) = known.filter(|known| known.revision > row.revision) {
                row.clone_from(newer);
            }
        }
        self.artifacts = list;
        true
    }

    /// Takes one artifact that was read again: its row changes, or it gets one.
    /// The list is in the order of making, the latest first.
    fn take_artifact(&mut self, now: &OrgArtifactSummary) {
        if let Some(row) = self.artifacts.iter_mut().find(|a| a.artifact_id == now.artifact_id) {
            if row.revision <= now.revision {
                row.clone_from(now);
            }
        } else if self.lists_new() && self.artifacts_filter.as_ref().is_some_and(|(scope, _)| scope == "all" || *scope == now.scope) {
            let at = self.artifacts.partition_point(|a| a.created_at > now.created_at);
            self.artifacts.insert(at, now.clone());
        }
    }

    /// Whether the list shows what is shared while it is open. A search shows
    /// what it found.
    fn lists_new(&self) -> bool {
        self.artifacts_filter.as_ref().is_some_and(|(_, words)| words.is_empty())
    }

    fn open_artifact(&self) -> Option<&OrgArtifactSummary> {
        self.selected_artifact.as_ref().map(|open| &open.summary)
    }
}

/// Who can read it. `sign`: what its sign says, where others can.
fn audience(window: &AppWindow, scope: &str, sign: Option<String>) -> String {
    match scope {
        // i18n: Shared artifacts, visibility limited to the owner
        "private" => sign.unwrap_or_else(|| tr!("Only you")),
        // i18n: Shared artifacts, organization-wide visibility
        "org" => tr!("Everyone"),
        other => match other.strip_prefix("group:") {
            Some(group) if !group.is_empty() => super::groups::directory(window).group(group),
            _ => String::new(),
        },
    }
}

pub(super) fn sync_list(window: &AppWindow) {
    let rows: Vec<OrgArtifactItem> = STATE.with_borrow(|st| {
        let open = st.open_artifact().map(|open| open.artifact_id.as_str());
        st.artifacts
            .iter()
            .map(|a| OrgArtifactItem {
                artifact_id: a.artifact_id.clone().into(),
                title: a.title.clone().into(),
                summary: a.summary.clone().into(),
                selected: Some(a.artifact_id.as_str()) == open,
            })
            .collect()
    });
    let bridge = window.global::<OrgBridge>();
    model_sync::sync_model_rc(&bridge.get_artifacts(), rows, |m| bridge.set_artifacts(m));
}

/// Shows an artifact on the page. A text is read there. Everything else has
/// the card that it has in a chat, and a picture is seen above it, too.
pub(super) fn show_detail(app: &App, window: &AppWindow, detail: OrgArtifactDetail) {
    let b = window.global::<OrgBridge>();
    let org = STATE.with_borrow(|st| st.orgs.active.key());
    let summary = &detail.summary;
    let row = artifact_row(&things::name(&org, &summary.artifact_id), summary, Some(&detail.content));
    let kind = row["type"].as_str().unwrap_or_default();
    let text = matches!(kind, "document" | "research");
    let words = row.as_object().filter(|_| text).map(clarp_core::text::shown_text).unwrap_or_default();

    b.set_selected_artifact_id(summary.artifact_id.clone().into());
    b.set_selected_artifact_title(summary.title.clone().into());
    b.set_selected_artifact_content(words.as_ref().into());
    let blocks: Vec<MessageBlock> = if words.is_empty() || !formatted(summary, kind) && row["beside"].is_null() {
        Vec::new()
    } else {
        pictures::document_blocks(&org, &clarp_engine::blocks::blocks(&words))
    };
    model_sync::sync_model_rc(&b.get_selected_artifact_blocks(), blocks, |m| b.set_selected_artifact_blocks(m));
    b.set_selected_artifact_filed(row["url"].is_string() || !row["beside"].is_null());
    b.set_selected_artifact_newer(false);
    // A drawing made of shapes can name files of its own, so it is only saved.
    let seen = row["mime_type"].as_str().is_some_and(|mime| mime.starts_with("image/") && mime != "image/svg+xml");
    media::show(window, row["url"].as_str().filter(|_| kind == "file" && seen).and_then(media_id));
    cards::open(Some((&summary.artifact_id, text)));
    STATE.with_borrow_mut(|st| {
        st.take_artifact(&detail.summary);
        st.selected_artifact = Some(detail);
    });
    sync_list(window);
    who_reads(app, window);
    cards::refresh(app, window);
}

/// The page says of the artifact that is open who can read it, when it
/// changed, and what the person can do about the first.
pub(crate) fn who_reads(app: &App, window: &AppWindow) {
    let open = STATE.with_borrow(|st| st.open_artifact().map(|open| (st.orgs.active.key(), open.clone())));
    let Some((org, open)) = open else { return };
    let signs = Signs::new(app);
    let sign = signs.of_theirs(&org, &open.artifact_id).map(|mark| mark.label);
    let changed = if open.updated_at > 0 { open.updated_at } else { open.created_at };
    let mut facts = vec![audience(window, &open.scope, sign), day_and_time(changed)];
    facts.retain(|fact| !fact.trim().is_empty());
    let facts = facts.join(clarp_core::text::list_comma());
    let lines: Vec<String> = [facts, signs.copied(&org, &open.artifact_id)].into_iter().filter(|line| !line.is_empty()).collect();
    let b = window.global::<OrgBridge>();
    b.set_selected_artifact_meta(lines.join("\n").into());
    b.set_selected_artifact_share(signs.say(&things::name(&org, &open.artifact_id)).label().into());
}

/// Whether the words of an artifact are Markdown. Whoever shares something
/// that this app doesn't know says in Markdown what it is.
fn formatted(artifact: &OrgArtifactSummary, kind: &str) -> bool {
    let written = artifact.content_type.to_ascii_lowercase();
    let unknown = !artifact.kind.is_empty() && artifact.kind != kind;
    unknown || written.contains("markdown") || (!artifact.kind.is_empty() && !written.starts_with("text/plain"))
}

/// The page shows no artifact.
pub(super) fn close_detail(window: &AppWindow) {
    let b = window.global::<OrgBridge>();
    b.set_selected_artifact_id("".into());
    b.set_selected_artifact_title("".into());
    b.set_selected_artifact_meta("".into());
    b.set_selected_artifact_share("".into());
    b.set_selected_artifact_content("".into());
    b.set_selected_artifact_blocks(Default::default());
    b.set_selected_artifact_file("".into());
    b.set_selected_artifact_filed(false);
    b.set_selected_artifact_newer(false);
    b.set_selected_artifact_image(Default::default());
    media::forget();
    cards::open(None);
}

pub(super) fn filter_scope(bridge: &OrgBridge<'_>) -> String {
    let group = bridge.get_artifacts_group_scope();
    if !group.trim().is_empty() {
        return group.trim().to_owned();
    }
    // A cleared group must not revive the previously submitted group filter.
    match bridge.get_artifacts_scope().trim() {
        "" => "all".to_owned(),
        stale if stale.starts_with("group:") => "all".to_owned(),
        scope => scope.to_owned(),
    }
}

/// Reads the list for the chosen audience and words, and says how it went.
pub(super) fn refresh(window: &AppWindow) {
    let Some((_, _, org)) = current_client() else { return };
    if !org.has_session() {
        // i18n: Organization > Artifacts, shown with a Sign in button
        ask_sign_in(window, tr!("Sign in to see shared artifacts."));
        return;
    }
    super::groups::load(window);
    let bridge = window.global::<OrgBridge>();
    let filter = (filter_scope(&bridge), bridge.get_artifacts_query().trim().to_owned());
    STATE.with_borrow_mut(|st| st.artifacts_filter = Some(filter.clone()));
    set_busy(window, true);
    list(filter, true);
}

fn list(filter: Filter, told: bool) {
    let Some((runtime, client, _)) = current_client() else { return };
    let (workspace, number) = STATE.with_borrow_mut(|st| {
        st.artifacts_asked += 1;
        (st.workspace, st.artifacts_asked)
    });
    runtime.spawn(async move {
        let (scope, words) = (filter.0.as_str(), filter.1.as_str());
        let res = client.list_artifacts((scope != "all").then_some(scope), (!words.is_empty()).then_some(words)).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if workspace != workspace::mark() { return; }
            match res {
                Ok(_) if STATE.with_borrow(|st| st.outdated(number, &filter)) => self::list(filter, told),
                Ok(list) => {
                    if STATE.with_borrow_mut(|st| st.take_artifacts(number, &filter, list)) {
                        sync_list(&window);
                    }
                    if told {
                        set_busy(&window, false);
                    }
                }
                Err(err) if told => set_error(&window, err),
                Err(_) => {}
            }
        });
    });
}

/// The organization is heard from now on. The list was read before that, and
/// may have changed in between.
pub(super) fn catch_up() {
    if let Some(filter) = STATE.with_borrow(|st| st.artifacts_filter.clone()) {
        list(filter, false);
    }
}

/// An artifact was shared or changed. Its row takes what the event says at
/// once, and the rest of it is read.
pub(super) fn follow(window: &AppWindow, change: &OrgArtifactChange) {
    let id = &change.artifact_id;
    let (moved, listed) = STATE.with_borrow_mut(|st| {
        let row = st.artifacts.iter_mut().find(|a| a.artifact_id == *id);
        let listed = row.is_some();
        (row.is_some_and(|row| row.follow(change)), listed || st.lists_new())
    });
    if moved {
        sync_list(window);
    }
    if listed {
        read_again(id);
    }
}

/// The member may read an artifact from now on, or no longer.
pub(super) fn access_changed(window: &AppWindow, id: &str, readable: bool) {
    if readable {
        STATE.with_borrow_mut(OrgState::access_moved);
        read_again(id);
    } else {
        ended(window, id);
    }
}

/// What the member cannot read any more leaves the page.
fn ended(window: &AppWindow, id: &str) {
    let (open, wanted) = STATE.with_borrow_mut(|st| {
        st.end_artifact(id);
        let wanted = st.wanted_artifact == id;
        if wanted {
            st.wanted_artifact.clear();
        }
        (st.selected_artifact.take_if(|open| open.summary.artifact_id == id).is_some(), wanted)
    });
    if open {
        close_detail(window);
    }
    if open || wanted {
        set_error(window, things::gone());
    }
    sync_list(window);
}

/// Reads one artifact of the list again. While it is read, another change
/// only makes it read once more. The one that is open is followed anyway.
fn read_again(id: &str) {
    if STATE.with_borrow(|st| st.wanted_artifact == id) {
        return;
    }
    let Some((runtime, client, _)) = current_client() else { return };
    let workspace = workspace::mark();
    let id = id.to_owned();
    let under_way = STATE.with_borrow_mut(|st| match st.artifacts_reading.get_mut(&id) {
        Some(reading) => {
            reading.changed = true;
            true
        }
        None => {
            st.artifacts_reading.insert(id.clone(), Reading::default());
            false
        }
    });
    if under_way {
        return;
    }
    runtime.spawn(async move {
        let res = client.get_artifact(&id).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if workspace != workspace::mark() { return; }
            let now = res.ok().map(|detail| detail.summary);
            let again = STATE.with_borrow_mut(|st| st.take_reading(&id, now.as_ref()));
            sync_list(&window);
            if again {
                read_again(&id);
            }
        });
    });
}

/// Opens an artifact on the page. Choosing the one that is open again shows
/// what is new in it.
fn select(app: &App, window: &AppWindow, id: &str) {
    let (org, shown) = STATE.with_borrow_mut(|st| {
        id.clone_into(&mut st.wanted_artifact);
        (st.orgs.active.key(), st.open_artifact().is_some_and(|open| open.artifact_id == id))
    });
    set_busy(window, !shown);
    if shown && window.global::<OrgBridge>().get_selected_artifact_newer() {
        return show_newest(app, window);
    }
    things::look_at(app, &org, id);
    // It is listed, so it may have been shared again since it was taken away.
    // The answer tells.
    if !app.people.borrow().artifact_closed(&org, id) {
        changed(app, window, &org, id);
    }
}

/// Shows the newest version of a text, which waited while somebody read.
fn show_newest(app: &App, window: &AppWindow) {
    let Some((org, id)) = shown_artifact() else { return };
    let newest = app.people.borrow().opened_artifact(&org, &id).and_then(|read| read.detail.clone());
    if let Some(newest) = newest {
        show_detail(app, window, newest);
    }
}

/// The artifact that is open, or about to be.
pub(crate) fn open_artifact() -> Option<(OrgKey, String)> {
    STATE.with_borrow(|st| (!st.wanted_artifact.is_empty()).then(|| (st.orgs.active.key(), st.wanted_artifact.clone())))
}

/// The one that is on the page, and which its buttons are about. Another one
/// may have been chosen since and is still being read.
pub(super) fn shown_artifact() -> Option<(OrgKey, String)> {
    STATE.with_borrow(|st| st.open_artifact().map(|open| (st.orgs.active.key(), open.artifact_id.clone())))
}

/// Shows what was read of the organization on screen: the artifact that is
/// open, and what came with the messages of a room.
pub(crate) fn people_changed(app: &App, window: &AppWindow, changes: &[PeopleChange]) {
    let org = STATE.with_borrow(|st| st.orgs.active.key());
    if app.people.borrow().organization(&org).is_none() {
        return;
    }
    let mut concerned = false;
    for change in changes {
        match change {
            PeopleChange::Artifact(of, id) if *of == org => changed(app, window, &org, id),
            PeopleChange::Account => {
                // It may not have been known yet when somebody asked for these.
                let wanted = open_artifact().map(|(_, id)| id);
                let unread = |id: &String| app.people.borrow().opened_artifact(&org, id).is_none();
                if let Some(id) = wanted.filter(unread) {
                    things::look_at(app, &org, &id);
                }
                cards::look(app);
            }
            _ => continue,
        }
        concerned = true;
    }
    if concerned {
        cards::refresh(app, window);
    }
}

/// Artifact `id` was read, or is not the member's to read any more.
fn changed(app: &App, window: &AppWindow, org: &OrgKey, id: &str) {
    if app.people.borrow().organization(org).is_none() {
        // It is known in a moment, and then the artifact is read.
        return;
    }
    if app.people.borrow().artifact_closed(org, id) {
        return ended(window, id);
    }
    if STATE.with_borrow(|st| st.wanted_artifact != id) {
        return;
    }
    let shown = STATE.with_borrow(|st| st.open_artifact().filter(|open| open.artifact_id == id).map(|open| open.revision));
    let (detail, problem) = {
        let people = app.people.borrow();
        let Some(read) = people.opened_artifact(org, id) else { return };
        let same = STATE.with_borrow(|st| st.selected_artifact == read.detail);
        ((!same).then(|| read.detail.clone()).flatten(), read.problem.clone())
    };
    let found = detail.is_some();
    match detail {
        // Nothing jumps under somebody who reads.
        Some(detail) if cards::reads() && shown.is_some_and(|shown| shown < detail.summary.revision) => {
            STATE.with_borrow_mut(|st| st.take_artifact(&detail.summary));
            sync_list(window);
            window.global::<OrgBridge>().set_selected_artifact_newer(true);
        }
        Some(detail) => show_detail(app, window, detail),
        None => {}
    }
    match problem {
        // What is on the page already stays there.
        _ if shown.is_some() => {}
        Some(problem) => set_error(window, problem),
        None if found => set_busy(window, false),
        None => {}
    }
}

/// Shares an artifact in the organization on screen, and says how it went.
/// Only what the form sent empties the form.
pub(super) fn publish(window: &AppWindow, request: OrgPublishArtifact, form: bool) {
    // What nobody else can read is not shared yet.
    let act = if request.scope == "private" { Act::Decide } else { Act::Share };
    let Some((runtime, client, _)) = client_to(act) else { return };
    set_busy(window, true);
    let workspace = workspace::mark();
    runtime.spawn(async move {
        let res = client.publish_artifact(&request).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if workspace != workspace::mark() { return; }
            match res {
                Ok(created) => {
                    if form {
                        STATE.with_borrow_mut(|st| st.publishing.clear());
                        let b = window.global::<OrgBridge>();
                        b.set_pub_art_title(SharedString::new());
                        b.set_pub_art_summary(SharedString::new());
                        b.set_pub_art_content(SharedString::new());
                        b.set_show_publish_artifact(false);
                    }
                    set_status(
                        &window,
                        // i18n: Shared artifacts, after publishing; {} is the artifact's title
                        tr!("Published {}.", created.title),
                    );
                    refresh(&window);
                }
                Err(err) => set_error(&window, err),
            }
        });
    });
}

pub(super) fn wire(bridge: &OrgBridge<'_>) {
    bridge.bind_refresh_artifacts(|| {
        if let Some(window) = crate::window() {
            refresh(&window);
        }
    });

    bridge.bind_select_artifact(|id| crate::with_window(|app, window| select(app, window, &id)));

    bridge.bind_show_newer_artifact(|| crate::with_window(|app, window| show_newest(app, window)));

    bridge.bind_download_artifact(|| crate::with_window(|app, _| {
        let Some((org, id)) = shown_artifact().filter(|(org, id)| rows::put(app, org, id)) else { return };
        artifacts_view::save_artifact_file(app, &things::name(&org, &id));
        crate::pump_now(app);
    }));

    bridge.bind_card_key(|id, text, control, alt, shift| {
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return false };
        crate::keymap::chord(&text, control, alt, shift).is_some_and(|chord| cards::key(&app, &window, &id, &chord))
    });

    bridge.bind_publish_artifact(|| {
        let Some(window) = crate::window() else { return };
        let b = window.global::<OrgBridge>();
        let request = OrgPublishArtifact {
            title: b.get_pub_art_title().to_string(),
            summary: b.get_pub_art_summary().to_string(),
            content_type: b.get_pub_art_type().to_string(),
            content: b.get_pub_art_content().to_string(),
            scope: match b.get_pub_art_scope().as_str() {
                "group" => format!("group:{}", b.get_pub_art_group().trim()),
                scope => scope.to_owned(),
            },
            source_room_id: None,
            source_agent: None,
            kind: String::new(),
            turn: STATE.with_borrow_mut(|st| {
                if st.publishing.is_empty() {
                    st.publishing = uuid::Uuid::new_v4().to_string();
                }
                st.publishing.clone()
            }),
        };
        if request.title.trim().is_empty() || request.content.trim().is_empty() || request.scope == "group:" {
            // i18n: Shared artifacts, missing publication fields
            set_error(&window, tr!("Enter a title, content and who can see it."));
            return;
        }
        publish(&window, request, true);
    });

    bridge.bind_open_artifact_in_panel(|| crate::with_window(|app, window| {
        if let Some((org, id)) = shown_artifact() {
            things::open_beside(app, window, &things::name(&org, &id));
        }
    }));
    bridge.bind_open_artifact_sharing(|| crate::with_window(|app, window| {
        if let Some((org, id)) = shown_artifact() {
            share_view::open(app, window, &things::name(&org, &id));
        }
    }));
    cards::wire(bridge);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The next one is chosen in the list while this one is still there.
    #[test]
    fn the_buttons_of_the_page_are_about_what_it_shows() {
        STATE.with_borrow_mut(|st| {
            st.wanted_artifact = "art_2".into();
            st.selected_artifact = Some(OrgArtifactDetail { summary: row("art_1", 3, 1), ..OrgArtifactDetail::default() });
        });
        assert_eq!(open_artifact().map(|(_, id)| id).as_deref(), Some("art_2"));
        assert_eq!(shown_artifact().map(|(_, id)| id).as_deref(), Some("art_1"));
        STATE.with_borrow_mut(|st| (st.wanted_artifact.clear(), st.selected_artifact.take()));
        assert_eq!(shown_artifact(), None);
    }

    fn row(id: &str, revision: u64, created_at: i64) -> OrgArtifactSummary {
        OrgArtifactSummary {
            artifact_id: id.into(),
            title: format!("{id} {revision}"),
            scope: "org".into(),
            revision,
            created_at,
            ..Default::default()
        }
    }

    fn titles(state: &OrgState) -> Vec<&str> {
        state.artifacts.iter().map(|a| a.title.as_str()).collect()
    }

    fn all() -> Filter {
        ("all".into(), String::new())
    }

    #[test]
    fn a_list_that_was_overtaken_changes_nothing() {
        let mut state = OrgState { artifacts_filter: Some(all()), ..Default::default() };
        assert!(state.take_artifacts(2, &all(), vec![row("plan", 2, 1), row("notes", 1, 1)]));
        assert!(!state.take_artifacts(1, &all(), vec![row("plan", 1, 1)]), "an older question");
        assert!(!state.take_artifacts(3, &("private".into(), String::new()), vec![]), "another filter");
        assert_eq!(titles(&state), ["plan 2", "notes 1"]);
        // The event about revision 4 arrived while the list was on its way.
        state.artifacts[0] = row("plan", 4, 1);
        assert!(state.take_artifacts(3, &all(), vec![row("plan", 3, 1)]));
        assert_eq!(titles(&state), ["plan 4"]);
    }

    #[test]
    fn what_ended_does_not_come_back_with_an_older_answer() {
        let mut state = OrgState { artifacts_filter: Some(all()), ..Default::default() };
        state.artifacts = vec![row("plan", 1, 20), row("notes", 1, 10)];
        // The list and the one artifact were asked for before access to it ended.
        state.artifacts_asked = 3;
        state.artifacts_taken = 2;
        state.artifacts_reading.insert("plan".into(), Reading::default());
        state.end_artifact("plan");
        assert_eq!(titles(&state), ["notes 1"]);
        assert!(state.outdated(3, &all()), "that list is asked for again");
        assert!(!state.outdated(3, &("private".into(), String::new())), "nobody waits for another audience");
        assert!(!state.outdated(1, &all()), "a later one was taken already");
        assert!(!state.outdated(4, &all()), "what is asked for from now on counts");
        assert!(!state.take_reading("plan", Some(&row("plan", 1, 20))));
        assert_eq!(titles(&state), ["notes 1"]);

        // It is shared again while the answer from before is still on its way.
        state.artifacts_reading.insert("plan".into(), Reading { changed: true, ended: true });
        assert!(state.take_reading("plan", Some(&row("plan", 1, 20))), "it is read once more");
        assert_eq!(titles(&state), ["notes 1"]);
        state.artifacts_reading.insert("plan".into(), Reading::default());
        assert!(!state.take_reading("plan", Some(&row("plan", 2, 20))));
        assert_eq!(titles(&state), ["plan 2", "notes 1"]);

        // A list from before that does not know it yet.
        state.artifacts_asked = 4;
        state.access_moved();
        assert!(state.outdated(4, &all()));
    }

    #[test]
    fn a_new_artifact_is_listed_where_it_belongs() {
        let mut state = OrgState { artifacts_filter: Some(all()), ..Default::default() };
        state.artifacts = vec![row("newest", 1, 30), row("oldest", 1, 10)];
        state.take_artifact(&row("between", 1, 20));
        assert_eq!(titles(&state), ["newest 1", "between 1", "oldest 1"]);
        state.take_artifact(&row("between", 2, 20));
        state.take_artifact(&row("between", 1, 20));
        assert_eq!(titles(&state), ["newest 1", "between 2", "oldest 1"], "a row never goes back");

        state.artifacts_filter = Some(("private".into(), String::new()));
        state.take_artifact(&row("public", 1, 40));
        state.artifacts_filter = Some(("all".into(), "plan".into()));
        state.take_artifact(&row("unsought", 1, 40));
        state.artifacts_filter = None;
        state.take_artifact(&row("unread", 1, 40));
        assert_eq!(state.artifacts.len(), 3, "a list shows only what it was asked for");
        state.artifacts_filter = Some(("all".into(), "plan".into()));
        state.take_artifact(&row("oldest", 2, 10));
        assert_eq!(titles(&state)[2], "oldest 2", "what a search found still changes");
    }
}
