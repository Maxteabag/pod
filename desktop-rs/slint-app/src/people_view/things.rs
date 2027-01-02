//! Opening what an organization shares, from a chat, a profile or a page: the
//! viewers and players are the ones that an own artifact has. What is read
//! or played stays the version it was when it was opened.

use std::cell::RefCell;

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::{OrgKey, media_id};
use clarp_core::tr;
use clarp_engine::{Change, Hydration, TextOf};
use clarp_engine::people::PeopleChange;
use slint::{ComponentHandle, SharedString};

use super::{names, rows};
use crate::artifact_panel::{self, PanelDocument};
use crate::{App, AppWindow, ArtifactPanelBridge, artifacts_view, form_server, org_view, playback, publications_view};

pub(crate) use names::{name, named, of_card as card_of, own};

/// What becomes of an artifact once all of it was read. It is given the name
/// of the card and the name of the version.
type Then = fn(&App, &AppWindow, &str, &str);

/// Where somebody is in the window.
#[derive(PartialEq)]
pub(super) struct Place {
    surface: SharedString,
    overlay: SharedString,
    pane: SharedString,
    chat: Option<ChatKey>,
}

impl Place {
    pub(super) fn now(app: &App, window: &AppWindow) -> Self {
        Self { surface: window.get_surface(), overlay: window.get_overlay(), pane: app.active_id(), chat: app.active_chat() }
    }
}

/// What somebody asked to see, and where they were.
struct Wanted {
    org: OrgKey,
    id: String,
    /// An older version than this is not what they asked for.
    at_least: u64,
    then: Then,
    place: Place,
}

/// What somebody wrote, on the side panel: its row in their chat.
#[derive(Clone)]
struct Words {
    org: OrgKey,
    chat: ChatKey,
    row: String,
}

impl Words {
    fn scope(&self) -> [&str; 4] {
        ["message", &self.org.org_id, &self.org.origin, &self.row]
    }
}

thread_local! {
    static WANTED: RefCell<Option<Wanted>> = const { RefCell::new(None) };
    static WORDS: RefCell<Option<Words>> = const { RefCell::new(None) };
    /// Those that are read again whenever they change, because somebody
    /// reads or plays them.
    static FOLLOWED: RefCell<Vec<(OrgKey, String)>> = const { RefCell::new(Vec::new()) };
    /// The one a viewer or player is about to take.
    static HANDED: RefCell<Option<(OrgKey, String)>> = const { RefCell::new(None) };
    /// The page that a card on screen waits for.
    static AWAITED: RefCell<Option<(OrgKey, String)>> = const { RefCell::new(None) };
    /// The organizations the person was in the last time, and as whom.
    static MEMBER_OF: RefCell<Vec<(OrgKey, UserId)>> = const { RefCell::new(Vec::new()) };
}

/// Opens the artifact the window calls `name`, once all of it was read. False
/// when it is not one of an organization.
pub(crate) fn open(app: &App, window: &AppWindow, name: &str) -> bool {
    let shown = rows::shown(name);
    if shown != name {
        // What plays is paused, or goes on.
        artifacts_view::open_version(app, window, name, &shown);
        return true;
    }
    want(app, window, name, artifacts_view::open_version)
}

/// The same for its page in the browser.
pub(crate) fn open_in_browser(app: &App, name: &str) -> bool {
    crate::window().is_some_and(|window| want(app, &window, name, artifacts_view::open_version_in_browser))
}

/// Opens it on the side panel, also when its card would play it.
pub(crate) fn open_beside(app: &App, window: &AppWindow, name: &str) {
    want(app, window, name, beside);
}

fn beside(app: &App, window: &AppWindow, _: &str, version: &str) {
    artifact_panel::open_item(app, window, version, version, None);
}

/// The same once version `at_least` of the artifact is here, or a later one.
pub(crate) fn show_newest(app: &App, window: &AppWindow, card: &str, at_least: u64) {
    want_from(app, window, card, at_least, beside);
}

/// Somebody waits for the artifact.
pub(crate) fn awaits(org: &OrgKey, id: &str) -> bool {
    WANTED.with_borrow(|wanted| wanted.as_ref().is_some_and(|wanted| wanted.org == *org && wanted.id == id))
}

/// Artifact `id` is on the Organization page. It is read again now and
/// whenever it changes.
pub(crate) fn look_at(app: &App, org: &OrgKey, id: &str) {
    follow_it(app, org, id);
    let_go(app);
}

/// The link of a text to the file that its organization keeps beside it. The
/// file is saved. False when no text on screen has such a file.
pub(crate) fn save_beside(url: &str) -> bool {
    if media_id(url).is_none() {
        return false;
    }
    let Some(app) = crate::app() else { return false };
    let page = org_view::open_artifact().map(|(org, id)| names::name(&org, &id)).unwrap_or_default();
    let texts = [artifact_panel::current_id(), crate::updates_view::current_report(), page];
    let text = texts.into_iter().find(|name| {
        names::named(name).is_some() && app.engine.borrow().artifact_row(name).is_some_and(|row| row["beside"]["url"] == url)
    });
    let Some(text) = text else { return false };
    artifacts_view::save_artifact_file(&app, &text);
    crate::pump_now(&app);
    true
}

fn want(app: &App, window: &AppWindow, name: &str, then: Then) -> bool {
    want_from(app, window, name, 0, then)
}

fn want_from(app: &App, window: &AppWindow, name: &str, at_least: u64, then: Then) -> bool {
    let Some((org, id)) = names::named(name) else { return false };
    // Something of an older version is opened from what shows it.
    if names::number(name).is_some() {
        then(app, window, name, name);
        return true;
    }
    follow_it(app, &org, &id);
    WANTED.set(Some(Wanted { org, id, at_least, then, place: Place::now(app, window) }));
    arrived(app, window);
    true
}

fn follow_it(app: &App, org: &OrgKey, id: &str) {
    FOLLOWED.with_borrow_mut(|followed| {
        if !followed.iter().any(|(of, known)| of == org && known == id) {
            followed.push((org.clone(), id.to_owned()));
        }
    });
    app.people.borrow_mut().open_artifact(org, id);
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
    let words = Words { org: org.clone(), chat: chat.clone(), row: row.to_owned() };
    // The panel asks whose it is while it opens.
    WORDS.set(Some(words.clone()));
    let can_save = app.people.borrow().keeps_copies(&chat);
    let document = PanelDocument { scope: &words.scope(), org, title: &title, summary: "", kind: "MESSAGE", html: false, text: &text, can_save };
    artifact_panel::show_document(app, window, &document);
}

/// Whose words are on the side panel, and the row they stand in.
pub(crate) fn words_beside(window: &AppWindow) -> Option<(ChatKey, String)> {
    let shown = |words: &&Words| artifact_panel::shows_document(window, &words.scope());
    WORDS.with_borrow(|words| words.as_ref().filter(shown).map(|words| (words.chat.clone(), words.row.clone())))
}

/// Somebody plays what the window calls `name`: it is read again whenever it
/// changes, until they are done.
pub(crate) fn keep_up(app: &App, name: &str) {
    let followed = |artifact: &(OrgKey, String)| FOLLOWED.with_borrow(|followed| followed.contains(artifact));
    if let Some((org, id)) = names::named(name).filter(|artifact| !followed(artifact)) {
        follow_it(app, &org, &id);
    }
}

/// The card `name` is on screen and draws a page, which is read for it. One
/// card waits for another.
pub(crate) fn read_for_card(app: &App, name: &str) {
    let awaited = AWAITED.with_borrow(Clone::clone);
    let busy = awaited.is_some_and(|(org, id)| app.engine.borrow().artifact_hydration(&names::name(&org, &id)) == Hydration::Loading);
    let Some((org, id)) = names::named(name).filter(|_| !busy) else { return };
    AWAITED.set(Some((org.clone(), id.clone())));
    follow_it(app, &org, &id);
    let_go(app);
}

/// The card `name` has what it waited for.
pub(crate) fn card_has_it(app: &App, name: &str) {
    let here = names::named(name);
    if AWAITED.with_borrow_mut(|awaited| awaited.take_if(|awaited| here.as_ref() == Some(&*awaited))).is_some() {
        let_go(app);
    }
}

/// What played ended. Its card shows the artifact as it is now.
pub(crate) fn play_ended() {
    let _ = slint::invoke_from_event_loop(|| {
        crate::with_window(|app, _| {
            let_go(app);
            app.refresh(&[Change::Updates]);
        });
    });
}

/// Something else was opened since.
pub(crate) fn give_up(app: &App) {
    WANTED.take();
    let_go(app);
}

/// The organization of what is on the side panel. None for what is one's own.
pub(crate) fn keeper_of_panel(window: &AppWindow) -> Option<OrgKey> {
    on_panel(window).map(|(org, _)| org)
}

/// The same, and what it is there: an artifact's ID, or the message it is.
pub(crate) fn on_panel(window: &AppWindow) -> Option<(OrgKey, String)> {
    names::named(&artifact_panel::current_id()).or_else(|| {
        let shown = |words: &&Words| artifact_panel::shows_document(window, &words.scope());
        WORDS.with_borrow(|words| words.as_ref().filter(shown).map(|words| (words.org.clone(), format!("message:{}", words.row))))
    })
}

/// The side panel was closed.
pub(crate) fn panel_closed(app: &App) {
    WORDS.take();
    let_go(app);
}

/// Nobody reads or plays these any more.
fn let_go(app: &App) {
    let used = [artifact_panel::current_id(), playback::playing_session()].map(|name| names::named(&name));
    let wanted = WANTED.with_borrow(|wanted| wanted.as_ref().map(|wanted| (wanted.org.clone(), wanted.id.clone())));
    let (handed, awaited) = (HANDED.with_borrow(Clone::clone), AWAITED.with_borrow(Clone::clone));
    let page = org_view::open_artifact();
    let left: Vec<_> = FOLLOWED.with_borrow_mut(|followed| {
        followed.extract_if(.., |artifact| !used.iter().chain([&wanted, &handed, &awaited, &page]).any(|used| used.as_ref() == Some(artifact))).collect()
    });
    let mut people = app.people.borrow_mut();
    for (org, id) in left {
        people.leave_artifact(&org, &id);
    }
}

/// Something was read, or is not the person's to read any more.
pub(super) fn follow(app: &App, window: &AppWindow, changes: &[PeopleChange]) {
    if !changes.iter().any(|change| matches!(change, PeopleChange::Artifact(..) | PeopleChange::Person(..) | PeopleChange::Account | PeopleChange::Conversation(..))) {
        return;
    }
    for (org, id) in rows::follow(app, changes) {
        over(app, window, &org, &id);
    }
    if changes.contains(&PeopleChange::Account) {
        leave_organizations(app);
    }
    arrived(app, window);
    if WORDS.with_borrow(|words| words.as_ref().is_some_and(|words| !still_there(app, words))) {
        WORDS.take();
        artifact_panel::close(app, window);
    }
    say_newer(app, window);
}

/// Where the person has no right to anything any more, or somebody else has
/// signed in, nothing stays of what they wrote, opened or kept at the top.
fn leave_organizations(app: &App) {
    let now: Vec<_> = {
        let people = app.people.borrow();
        let here = people.organizations().iter().filter(|organization| !organization.is_over());
        here.map(|organization| (organization.key.clone(), organization.me().clone())).collect()
    };
    let before = MEMBER_OF.replace(now.clone());
    let left: Vec<_> = before.into_iter().filter(|member| !now.contains(member)).map(|(org, _)| org).collect();
    if left.is_empty() {
        return;
    }
    for org in &left {
        app.engine.borrow_mut().forget_drafts_of(org);
        super::list::forget(app, org);
        org_view::forget_pictures_of(org);
    }
    super::trim_caches();
    app.reload_drafts();
    artifacts_view::copies::keep_only(now.into_iter().map(|(org, _)| org).filter(|org| !left.contains(org)).collect());
}

fn still_there(app: &App, words: &Words) -> bool {
    let people = app.people.borrow();
    people.conversation(&words.chat).is_some_and(|conversation| conversation.rows().iter().any(|message| message.id == words.row))
}

/// Says beside what is read that a newer version of it is there, unless the
/// person looks at what was before, or wrote something that is not saved yet:
/// then saving it asks them. The card of what plays says it there.
pub(crate) fn say_newer(app: &App, window: &AppWindow) {
    let panel = window.global::<ArtifactPanelBridge>();
    let older = || rows::is_older(app, &artifact_panel::current_id()) || artifact_panel::behind(app, window);
    let newer = panel.get_open() && !panel.get_dirty() && !artifact_panel::looks_back() && older();
    if panel.get_newer() != newer {
        panel.set_newer(newer);
    }
}

/// The same on the card of what plays. It plays on in the newest version, or
/// waits there when it was paused.
pub(crate) fn play_newer(app: &App, window: &AppWindow, card: &str) {
    if rows::shown(card) == card {
        return;
    }
    if playback::sounding() {
        want(app, window, card, artifacts_view::open_version);
    } else {
        playback::close();
    }
}

/// With the keyboard: on the selected card, or else on the side panel.
pub(crate) fn show_newer_here(app: &App, window: &AppWindow) -> bool {
    let card = artifacts_view::selected(app).filter(|card| rows::is_older(app, &rows::shown(card)));
    if let Some(card) = card {
        play_newer(app, window, &card);
        return true;
    }
    let newer = window.global::<ArtifactPanelBridge>().get_newer();
    if newer {
        artifact_panel::show_newer(app, window);
    }
    newer
}

fn arrived(app: &App, window: &AppWindow) {
    let Some(wanted) = WANTED.take() else { return };
    if wanted.place != Place::now(app, window) {
        return let_go(app);
    }
    // No card had it before, so nobody else puts it in its row.
    rows::put(app, &wanted.org, &wanted.id);
    let card = name(&wanted.org, &wanted.id);
    let read = app.engine.borrow().artifact_hydration(&card);
    let closed = app.people.borrow().artifact_closed(&wanted.org, &wanted.id);
    let late = wanted.at_least > 0 && app.engine.borrow().artifact_row(&card).and_then(|row| row["revision"].as_u64()) < Some(wanted.at_least);
    let problem = match read {
        _ if closed => gone(),
        Hydration::Ready if !late => {
            let version = rows::pin(app, &card);
            HANDED.set(Some((wanted.org, wanted.id)));
            (wanted.then)(app, window, &card, &version);
            HANDED.take();
            let_go(app);
            return say_newer(app, window);
        }
        Hydration::Failed(why) => why,
        _ => {
            // Nothing was heard of it anywhere, and it can't be asked for.
            let problem = app.people.borrow().opened_artifact(&wanted.org, &wanted.id).and_then(|opened| opened.problem.clone());
            let Some(problem) = problem else { return WANTED.set(Some(wanted)) };
            problem
        }
    };
    let_go(app);
    app.engine.borrow_mut().report_error(&problem);
}

/// The person may not read it any more: nothing shows or plays it from now
/// on, and nothing of it is kept.
fn over(app: &App, window: &AppWindow, org: &OrgKey, id: &str) {
    let its = |name: &str| names::named(name).is_some_and(|(of, known)| of == *org && known == id);
    let read = its(&artifact_panel::current_id());
    let played = its(&playback::playing_session());
    let place = artifact_panel::kept_scope(&app.engine.borrow(), &name(org, id));
    if let Some(text) = text(app, org, id) {
        app.engine.borrow_mut().keep_unsaved_text(&text, None);
    }
    for name in &names::all(org, id) {
        form_server::forget(name);
        publications_view::forget(name);
        app.engine.borrow_mut().forget_shared(name);
    }
    if played {
        playback::endpoint_changed();
    }
    if let Some(place) = place {
        playback::places::Resume::forget(&place);
    }
    if read {
        artifact_panel::close(app, window);
    }
    artifact_panel::forget_file(&(org.clone(), id.to_owned()));
    artifacts_view::trim_caches();
    org_view::forget_pictures_of(org);
    artifacts_view::copies::end(org, id);
    // Whoever signed out or left knows why, and who was signed out is told.
    let member = app.people.borrow().organization(org).is_some_and(|org| !org.is_over());
    let why = artifact_panel::why_transcript_gone(app, org, id).unwrap_or_else(gone);
    if member && (read || played) && !why.is_empty() {
        app.engine.borrow_mut().report_error(&why);
    }
}

/// Where this computer keeps what the person wrote in a shared text and has
/// not saved. None when nobody is signed in there.
pub(crate) fn text(app: &App, org: &OrgKey, id: &str) -> Option<TextOf> {
    app.people.borrow().organization(org).map(|organization| TextOf::shared(org, organization.me(), id))
}

pub(crate) fn gone() -> String {
    // i18n: card in a chat between people, in place of an artifact that the person may not see any more
    tr!("No longer shared with you")
}
