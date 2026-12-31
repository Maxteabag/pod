//! What was shared in a chat, as the cards an agent's artifacts have. An
//! organization's artifact can have the same ID as a Host's, or as another
//! organization's, so the window calls it by a name of its own.

use std::cell::RefCell;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{OrgArtifactSummary, OrgKey};
use clarp_core::tr;
use clarp_engine::people::PeopleChange;
use serde_json::{Value, json};
use slint::SharedString;

use crate::artifact_panel::{self, PanelDocument};
use crate::{App, AppWindow, org_view};

const START: &str = "shared:";

/// What somebody asked to see, and where they were.
struct Wanted {
    org: OrgKey,
    id: String,
    surface: SharedString,
    overlay: SharedString,
    pane: SharedString,
    chat: Option<ChatKey>,
}

impl Wanted {
    fn on_screen(&self, app: &App, window: &AppWindow) -> bool {
        window.get_surface() == self.surface
            && window.get_overlay() == self.overlay
            && app.active_id() == self.pane
            && app.active_chat() == self.chat
    }
}

/// What the side panel shows.
#[derive(Clone)]
enum Beside {
    Artifact { org: OrgKey, id: String, account: String, revision: u64 },
    /// What somebody wrote, by its row in their chat.
    Message { org: OrgKey, chat: ChatKey, row: String },
}

impl Beside {
    fn scope(&self) -> [&str; 5] {
        match self {
            Self::Artifact { org, id, account, .. } => ["organization", &org.org_id, &org.origin, account, id],
            Self::Message { org, row, .. } => ["message", &org.org_id, &org.origin, "", row],
        }
    }

    fn shown(&self, window: &AppWindow) -> bool {
        artifact_panel::shows_document(window, &self.scope())
    }

    /// Nobody looks at it any more.
    fn let_go(&self, app: &App) {
        if let Self::Artifact { org, id, .. } = self {
            app.people.borrow_mut().leave_artifact(org, id);
        }
    }
}

thread_local! {
    static NAMES: RefCell<Vec<(OrgKey, String)>> = const { RefCell::new(Vec::new()) };
    static WANTED: RefCell<Option<Wanted>> = const { RefCell::new(None) };
    static BESIDE: RefCell<Option<Beside>> = const { RefCell::new(None) };
}

/// Opens the artifact the window calls `name`, once it is read. False when
/// it is not one of an organization.
pub(crate) fn open(app: &App, window: &AppWindow, name: &str) -> bool {
    let Some((org, id)) = named(name) else { return false };
    app.people.borrow_mut().open_artifact(&org, &id);
    let (surface, overlay) = (window.get_surface(), window.get_overlay());
    WANTED.set(Some(Wanted { org, id, surface, overlay, pane: app.active_id(), chat: app.active_chat() }));
    arrived(app, window);
    true
}

/// Opens a message of the teammate's chat in `pane` beside it: what was
/// shared with it, or else its words.
pub(crate) fn open_message(app: &App, window: &AppWindow, pane: &str, row: &str) {
    let Some(chat) = super::with(app, pane) else { return };
    let ChatKey::Teammate { org, .. } = &chat else { return };
    let (shared, title) = {
        let people = app.people.borrow();
        let shared = people.talk(&chat).and_then(|talk| talk.artifacts().find(|(of, _)| *of == row).map(|(_, id)| id.to_owned()));
        (shared, people.person(&chat).map(|person| person.name.to_owned()).unwrap_or_default())
    };
    if let Some(id) = shared {
        open(app, window, &name(org, &id));
        return;
    }
    let Some(text) = crate::select_text::message_text(app, pane, row) else { return };
    let beside = Beside::Message { org: org.clone(), chat: chat.clone(), row: row.to_owned() };
    put_beside(app, &beside);
    let document = PanelDocument { scope: &beside.scope(), org, title: &title, summary: "", kind: "MESSAGE", html: false, text: &text };
    artifact_panel::show_document(app, window, &document);
}

/// The panel asks whose it is while it opens, so this is said before.
fn put_beside(app: &App, beside: &Beside) {
    if let Some(before) = BESIDE.replace(Some(beside.clone())).filter(|before| before.scope() != beside.scope()) {
        before.let_go(app);
    }
}

/// Something else was opened since.
pub(crate) fn give_up(app: &App) {
    if let Some(wanted) = WANTED.take() {
        leave(app, &wanted.org, &wanted.id);
    }
}

/// Nobody looks at it any more, unless it is on the side panel.
fn leave(app: &App, org: &OrgKey, id: &str) {
    let beside = BESIDE.with_borrow(|beside| matches!(beside, Some(Beside::Artifact { org: of, id: shown, .. }) if of == org && shown == id));
    if !beside {
        app.people.borrow_mut().leave_artifact(org, id);
    }
}

/// Whether the side panel shows something that was opened here.
pub(crate) fn on_panel(window: &AppWindow) -> bool {
    BESIDE.with_borrow(|beside| beside.as_ref().is_some_and(|beside| beside.shown(window)))
}

/// The document on the side panel was closed.
pub(crate) fn document_closed(app: &App) {
    if let Some(beside) = BESIDE.take() {
        beside.let_go(app);
    }
}

/// An artifact was read, or an organization was left.
pub(super) fn follow(app: &App, window: &AppWindow, changes: &[PeopleChange]) {
    if changes.iter().any(|change| matches!(change, PeopleChange::Artifact(..) | PeopleChange::Account)) {
        arrived(app, window);
        refresh(app, window);
    }
}

fn arrived(app: &App, window: &AppWindow) {
    let Some(wanted) = WANTED.take() else { return };
    if !wanted.on_screen(app, window) {
        return leave(app, &wanted.org, &wanted.id);
    }
    let people = app.people.borrow();
    let Some(opened) = people.opened_artifact(&wanted.org, &wanted.id) else { return };
    let problem = if opened.gone { Some(gone()) } else { opened.problem.clone() };
    if let Some(problem) = problem {
        drop(people);
        leave(app, &wanted.org, &wanted.id);
        app.engine.borrow_mut().report_error(&problem);
        return;
    }
    let Some(detail) = opened.detail.clone() else {
        drop(people);
        return WANTED.set(Some(wanted));
    };
    drop(people);
    let Some((account, name)) = org_view::account::member_of(&wanted.org) else { return };
    let org = wanted.org.clone();
    let beside = Beside::Artifact { org: wanted.org, id: wanted.id, account, revision: detail.summary.revision };
    put_beside(app, &beside);
    artifact_panel::show_document(app, window, &org_view::artifact_document(&beside.scope(), &org, &name, &detail));
}

/// Changes it where it is read, or closes it when it is not the person's to
/// read any more.
fn refresh(app: &App, window: &AppWindow) {
    let Some(mut beside) = BESIDE.take() else { return };
    if !beside.shown(window) {
        return beside.let_go(app);
    }
    let there = match &beside {
        Beside::Message { chat, row, .. } => {
            let people = app.people.borrow();
            people.conversation(chat).is_some_and(|conversation| conversation.rows().iter().any(|message| message.id == *row))
        }
        Beside::Artifact { org, id, .. } => app.people.borrow().opened_artifact(org, id).is_some_and(|opened| !opened.gone),
    };
    if !there {
        beside.let_go(app);
        artifact_panel::close(app, window);
        if matches!(beside, Beside::Artifact { .. }) {
            app.engine.borrow_mut().report_error(&gone());
        }
        return;
    }
    let newer = match &beside {
        Beside::Artifact { org, id, revision, .. } => {
            let detail = app.people.borrow().opened_artifact(org, id).and_then(|opened| opened.detail.clone());
            detail.filter(|detail| detail.summary.revision > *revision)
        }
        Beside::Message { .. } => None,
    };
    if let Some(detail) = newer
        && let Beside::Artifact { org, revision, .. } = &mut beside
        && let Some((_, name)) = org_view::account::member_of(org)
    {
        *revision = detail.summary.revision;
        let org = org.clone();
        artifact_panel::refresh_document(window, &org_view::artifact_document(&beside.scope(), &org, &name, &detail));
    }
    BESIDE.set(Some(beside));
}

fn gone() -> String {
    // i18n: card in a chat between people, in place of an artifact that the person may not see any more
    tr!("No longer shared with you")
}

/// What the window calls artifact `id` of `org`.
pub(crate) fn name(org: &OrgKey, id: &str) -> String {
    NAMES.with_borrow_mut(|names| {
        let at = names.iter().position(|(owner, known)| owner == org && known == id).unwrap_or_else(|| {
            names.push((org.clone(), id.to_owned()));
            names.len() - 1
        });
        format!("{START}{at}")
    })
}

/// The artifact the window means by `text`.
pub(crate) fn named(text: &str) -> Option<(OrgKey, String)> {
    let at: usize = text.strip_prefix(START)?.parse().ok()?;
    NAMES.with_borrow(|names| names.get(at).cloned())
}

/// The kind of card for what is in it.
fn kind(content_type: &str) -> &'static str {
    match content_type.split([';', '/']).next().unwrap_or_default().trim() {
        "image" => "image",
        "text" => "document",
        _ => "file",
    }
}

/// The card of an artifact, in the form of a Host's. `artifact` is None for
/// one that is not shared with the person any more.
pub(crate) fn card(org: &OrgKey, id: &str, artifact: Option<&OrgArtifactSummary>) -> Value {
    let name = name(org, id);
    let Some(artifact) = artifact else {
        return json!({"artifact_id": name, "type": "document", "title": gone()});
    };
    let kind = kind(&artifact.content_type);
    json!({
        "artifact_id": name, "type": kind, "title": artifact.title, "summary": artifact.summary,
        "file_name": if kind == "file" { artifact.title.as_str() } else { "" },
        "content_type": artifact.content_type, "updated_at": format!("{}@{}", artifact.revision, artifact.updated_at),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_id_in_two_organizations_is_two_artifacts() {
        let (alpha, beta) = (OrgKey::new("org-alpha", "https://alpha.example.test"), OrgKey::new("org-beta", "https://beta.example.test"));
        let (one, other) = (name(&alpha, "art_plan"), name(&beta, "art_plan"));
        assert_ne!(one, other);
        assert_eq!(name(&alpha, "art_plan"), one, "it keeps its name");
        assert_eq!(named(&other), Some((beta, "art_plan".into())));
        for text in ["", "art_plan", "shared:", "shared:x", "shared:9999"] {
            assert_eq!(named(text), None, "{text}");
        }
        assert!(!one.contains("art_plan"), "whoever hears the name learns nothing");
    }

    #[test]
    fn a_card_is_of_the_kind_of_what_is_in_it() {
        let org = OrgKey::new("org-alpha", "https://alpha.example.test");
        let artifact = |content_type: &str| OrgArtifactSummary { title: "Plan".into(), content_type: content_type.into(), revision: 3, ..Default::default() };
        for (content_type, wanted) in [("text/markdown", "document"), ("text/html; charset=utf-8", "document"), ("image/png", "image"), ("application/pdf", "file"), ("audio/mpeg", "file"), ("", "file")] {
            assert_eq!(card(&org, "art_plan", Some(&artifact(content_type)))["type"], wanted, "{content_type}");
        }
        let gone = card(&org, "art_plan", None);
        assert_eq!(gone["artifact_id"], card(&org, "art_plan", Some(&artifact("image/png")))["artifact_id"]);
        assert!(gone.get("summary").is_none());
    }
}
