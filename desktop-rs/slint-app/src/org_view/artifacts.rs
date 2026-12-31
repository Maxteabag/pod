//! What members share: the list, the artifact that is open, and the one on the
//! side panel. When somebody changes one, it changes where it is read.

use std::cell::RefCell;

use crate::control::bindings::*;
use clarp_core::org_client::{
    OrgArtifactChange, OrgArtifactDetail, OrgArtifactSummary, OrgConnection, OrgKey, OrgPublishArtifact,
};
use clarp_core::tr;
use slint::{ComponentHandle, SharedString};

use crate::artifact_panel::{self, PanelDocument};
use crate::{AppWindow, MessageBlock, OrgArtifactItem, OrgBridge, model_sync};

use super::{
    OrgState, STATE, ask_sign_in, current_client, day_and_time, media, pictures, set_busy, set_error, set_status,
    switcher, workspace,
};

/// The audience and the words a list was asked for.
pub(super) type Filter = (String, String);

/// The artifact that was opened on the side panel last.
#[derive(Clone)]
struct Opened {
    org: OrgKey,
    user: String,
    id: String,
    revision: u64,
}

impl Opened {
    fn scope(&self) -> [&str; 5] {
        ["organization", &self.org.org_id, &self.org.origin, &self.user, &self.id]
    }

    fn belongs_to(&self, org: &OrgConnection) -> bool {
        self.org == org.key() && self.user == org.user_id
    }
}

thread_local! {
    static PANEL: RefCell<Option<Opened>> = const { RefCell::new(None) };
}

impl OrgState {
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

fn audience(window: &AppWindow, scope: &str) -> String {
    match scope {
        // i18n: Shared artifacts, visibility limited to the owner
        "private" => tr!("Only you"),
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

/// Shows an artifact on the page: its text, its file or both. One that is on
/// the page already changes in place.
pub(super) fn show_detail(window: &AppWindow, detail: OrgArtifactDetail) {
    let b = window.global::<OrgBridge>();
    let summary = &detail.summary;
    b.set_selected_artifact_id(summary.artifact_id.clone().into());
    b.set_selected_artifact_title(summary.title.clone().into());
    let changed = if summary.updated_at > 0 { summary.updated_at } else { summary.created_at };
    let mut parts = vec![audience(window, &summary.scope), day_and_time(changed)];
    parts.retain(|part| !part.trim().is_empty());
    let kind = if is_html(summary) {
        "page"
    } else if summary.content_type.to_ascii_lowercase().contains("markdown") {
        "markdown"
    } else {
        "text"
    };
    let blocks: Vec<MessageBlock> = if kind == "markdown" {
        let org = STATE.with_borrow(|st| st.orgs.active.key());
        pictures::document_blocks(&org, &clarp_engine::blocks::blocks(&detail.content))
    } else {
        Vec::new()
    };
    b.set_selected_artifact_kind(kind.into());
    model_sync::sync_model_rc(&b.get_selected_artifact_blocks(), blocks, |m| b.set_selected_artifact_blocks(m));
    b.set_selected_artifact_meta(parts.join(clarp_core::text::list_comma()).into());
    b.set_selected_artifact_content(detail.content.clone().into());
    media::show(window, summary.media_id.as_deref());
    STATE.with_borrow_mut(|st| {
        st.take_artifact(&detail.summary);
        st.selected_artifact = Some(detail);
    });
    sync_list(window);
}

/// The page shows no artifact.
pub(super) fn close_detail(window: &AppWindow) {
    let b = window.global::<OrgBridge>();
    b.set_selected_artifact_id("".into());
    b.set_selected_artifact_title("".into());
    b.set_selected_artifact_meta("".into());
    b.set_selected_artifact_kind("".into());
    b.set_selected_artifact_content("".into());
    b.set_selected_artifact_blocks(Default::default());
    b.set_selected_artifact_file("".into());
    b.set_selected_artifact_image(Default::default());
}

fn is_html(summary: &OrgArtifactSummary) -> bool {
    summary.content_type.to_ascii_lowercase().contains("html")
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

/// The organization is heard from now on. What was read before that may have
/// changed in between.
pub(super) fn catch_up(window: &AppWindow) {
    let (filter, open) = STATE.with_borrow(|st| {
        (st.artifacts_filter.clone(), st.open_artifact().map(|open| open.artifact_id.clone()))
    });
    if let Some(filter) = filter {
        list(filter, false);
    }
    let beside = on_panel(window).filter(|id| Some(id) != open.as_ref());
    for id in open.into_iter().chain(beside) {
        read_again(&id);
    }
}

/// An artifact was shared or changed. Its row takes what the event says at
/// once. The rest of it is read where it is listed or open.
pub(super) fn follow(window: &AppWindow, change: &OrgArtifactChange) {
    let id = &change.artifact_id;
    let (moved, listed, open) = STATE.with_borrow_mut(|st| {
        let row = st.artifacts.iter_mut().find(|a| a.artifact_id == *id);
        let listed = row.is_some();
        let moved = row.is_some_and(|row| row.follow(change));
        let open = st.open_artifact().is_some_and(|open| open.artifact_id == *id);
        (moved, listed || st.lists_new(), open)
    });
    if moved {
        sync_list(window);
    }
    if listed || open || on_panel(window).as_ref() == Some(id) {
        read_again(id);
    }
}

/// The member may read an artifact from now on, or no longer. What they
/// cannot read any more leaves the page and the side panel.
pub(super) fn access_changed(window: &AppWindow, id: &str, readable: bool) {
    if readable {
        read_again(id);
        return;
    }
    if on_panel(window).as_deref() == Some(id)
        && let Some(app) = crate::app()
    {
        artifact_panel::close(&app, window);
    }
    let open = STATE.with_borrow_mut(|st| {
        st.artifacts.retain(|a| a.artifact_id != id);
        st.selected_artifact.take_if(|open| open.summary.artifact_id == id).is_some()
    });
    if open {
        close_detail(window);
    }
    sync_list(window);
}

/// Reads one artifact again, and shows it where the old one is. While it is
/// read, another change only makes it read once more.
fn read_again(id: &str) {
    let Some((runtime, client, _)) = current_client() else { return };
    let workspace = workspace::mark();
    let id = id.to_owned();
    let under_way = STATE.with_borrow_mut(|st| st.artifacts_reading.insert(id.clone(), false).is_some());
    if under_way {
        STATE.with_borrow_mut(|st| st.artifacts_reading.insert(id, true));
        return;
    }
    runtime.spawn(async move {
        let res = client.get_artifact(&id).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if workspace != workspace::mark() { return; }
            let changed = STATE.with_borrow_mut(|st| st.artifacts_reading.remove(&id)) == Some(true);
            if let Ok(detail) = res {
                take(&window, detail);
            }
            if changed {
                read_again(&id);
            }
        });
    });
}

fn take(window: &AppWindow, detail: OrgArtifactDetail) {
    refresh_panel(window, &detail);
    let summary = &detail.summary;
    let behind = STATE.with_borrow_mut(|st| {
        st.take_artifact(summary);
        st.open_artifact().is_some_and(|open| open.artifact_id == summary.artifact_id && open.revision < summary.revision)
    });
    if behind {
        show_detail(window, detail);
    } else {
        sync_list(window);
    }
}

/// Opens an artifact on the page.
fn select(window: &AppWindow, id: &str) {
    let Some((runtime, client, _)) = current_client() else { return };
    let id = id.to_owned();
    STATE.with_borrow_mut(|st| st.wanted_artifact.clone_from(&id));
    set_busy(window, true);
    let workspace = workspace::mark();
    runtime.spawn(async move {
        let res = client.get_artifact(&id).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if workspace != workspace::mark() { return; }
            if STATE.with_borrow(|st| st.wanted_artifact != id) { return; }
            match res {
                Ok(detail) => {
                    refresh_panel(&window, &detail);
                    show_detail(&window, detail);
                    set_busy(&window, false);
                }
                Err(err) => set_error(&window, err),
            }
        });
    });
}

/// Shares an artifact in the organization on screen, and says how it went.
/// Only what the form sent empties the form.
pub(super) fn publish(window: &AppWindow, request: OrgPublishArtifact, form: bool) {
    let Some((runtime, client, _)) = current_client() else { return };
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

// ---- The side panel

pub(crate) fn document<'a>(scope: &'a [&'a str], key: &'a OrgKey, org: &'a str, detail: &'a OrgArtifactDetail) -> PanelDocument<'a> {
    let summary = &detail.summary;
    PanelDocument {
        scope,
        org: key,
        title: if summary.title.is_empty() { &summary.artifact_id } else { &summary.title },
        summary: &summary.summary,
        kind: org,
        html: is_html(summary),
        text: &detail.content,
    }
}

/// Opens the artifact that is on the page. It is a standalone document: its ID
/// can also name a chat artifact, which must never supply a page or grants.
fn open_on_panel() {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
    let open = STATE.with_borrow(|st| st.selected_artifact.clone().map(|detail| (st.orgs.active.clone(), detail)));
    let Some((org, detail)) = open else { return };
    let opened = Opened {
        org: org.key(),
        user: org.user_id.clone(),
        id: detail.summary.artifact_id.clone(),
        revision: detail.summary.revision,
    };
    // The panel asks whose it is while it opens.
    PANEL.set(Some(opened.clone()));
    artifact_panel::show_document(&app, &window, &document(&opened.scope(), &opened.org, &switcher::name(&org), &detail));
    super::live::sync(&window);
}

/// The artifact on the side panel, if it is one of the organization on screen.
pub(super) fn on_panel(window: &AppWindow) -> Option<String> {
    panel_shows(window, |opened, active| opened.belongs_to(active).then(|| opened.id.clone())).flatten()
}

/// Whether the side panel shows an artifact this member was given there.
pub(super) fn panel_belongs_to(window: &AppWindow, org: &OrgConnection) -> bool {
    panel_shows(window, |opened, _| opened.belongs_to(org)).unwrap_or(false)
}

fn panel_shows<T>(window: &AppWindow, look: impl FnOnce(&Opened, &OrgConnection) -> T) -> Option<T> {
    PANEL.with_borrow(|opened| {
        let opened = opened.as_ref().filter(|opened| artifact_panel::shows_document(window, &opened.scope()))?;
        Some(STATE.with_borrow(|st| look(opened, &st.orgs.active)))
    })
}

fn refresh_panel(window: &AppWindow, detail: &OrgArtifactDetail) {
    if on_panel(window).as_ref() != Some(&detail.summary.artifact_id) {
        return;
    }
    let org = STATE.with_borrow(|st| switcher::name(&st.orgs.active));
    let behind = PANEL.with_borrow_mut(|opened| {
        let opened = opened.as_mut().filter(|opened| opened.revision < detail.summary.revision)?;
        opened.revision = detail.summary.revision;
        Some(opened.clone())
    });
    if let Some(opened) = behind {
        artifact_panel::refresh_document(window, &document(&opened.scope(), &opened.org, &org, detail));
    }
}

/// Another organization or account is on screen. The side panel does not keep
/// an artifact that was shared with somebody else.
pub(super) fn leave_panel(window: &AppWindow) {
    if panel_shows(window, |opened, active| !opened.belongs_to(active)).unwrap_or(false)
        && let Some(app) = crate::app()
    {
        artifact_panel::close(&app, window);
    }
}

pub(super) fn wire(bridge: &OrgBridge<'_>) {
    bridge.bind_refresh_artifacts(|| {
        if let Some(window) = crate::window() {
            refresh(&window);
        }
    });

    bridge.bind_select_artifact(|id| {
        if let Some(window) = crate::window() {
            select(&window, &id);
        }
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
        };
        if request.title.trim().is_empty() || request.content.trim().is_empty() || request.scope == "group:" {
            // i18n: Shared artifacts, missing publication fields
            set_error(&window, tr!("Enter a title, content and who can see it."));
            return;
        }
        publish(&window, request, true);
    });

    bridge.bind_open_artifact_in_panel(open_on_panel);
}

#[cfg(test)]
mod tests {
    use super::*;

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
