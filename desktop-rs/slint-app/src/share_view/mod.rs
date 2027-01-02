//! The sheet where somebody says who can read an artifact. It is the same for
//! what one's own computer keeps and for what only an organization has, and
//! it opens wherever the artifact is shown.

mod drawn;
mod marks;
mod sheet;

use crate::control::bindings::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clarp_core::org_client::Act;
use clarp_engine::people::PeopleChange;
use clarp_engine::sharing::{Outcome, SharingProblem};
use slint::ComponentHandle;

use clarp_presenter::sharing::{Next, Note, Say};
pub(crate) use marks::{Signs, footprint, on_panel};
use sheet::{Open, Stands, What};

use crate::artifact_panel::{self, show_save_toast};
use crate::people_view::{self, names, person};
use crate::{App, AppWindow, ShareBridge, artifacts_view, commands, control, publications_view};

pub(crate) const OVERLAY: &str = "share";
/// How long typing waits before the organization is asked.
const PAUSE: Duration = Duration::from_millis(120);

/// What the sheet lies on, and what had the keyboard there.
struct Below {
    overlay: String,
    panel: bool,
    region: &'static str,
}

thread_local! {
    static OPEN: RefCell<Option<(Open, Below)>> = const { RefCell::new(None) };
    /// What was still being done when the person went on to something else.
    static LEFT: RefCell<Vec<Open>> = const { RefCell::new(Vec::new()) };
    static TYPING: slint::Timer = slint::Timer::default();
}

/// Nothing that opens or closes a dialog runs inside.
fn with<R>(run: impl FnOnce(&mut Open) -> R) -> Option<R> {
    OPEN.with_borrow_mut(|open| open.as_mut().map(|(open, _)| run(open)))
}

static SCHEDULED: AtomicBool = AtomicBool::new(false);

/// An answer arrived, on whichever thread.
fn wake() {
    if !SCHEDULED.swap(true, Ordering::AcqRel) && slint::invoke_from_event_loop(woken).is_err() {
        SCHEDULED.store(false, Ordering::Release);
    }
}

fn woken() {
    SCHEDULED.store(false, Ordering::Release);
    crate::with_window(|app, window| settle(app, window));
}

pub(crate) fn is_open(app: &App) -> bool {
    app.overlay.borrow().as_str() == OVERLAY
}

/// With the keyboard: for the selected card. False where the person has no say
/// in who reads it.
pub(crate) fn open_selected(app: &Rc<App>, window: &AppWindow) -> bool {
    artifacts_view::selected(app).is_some_and(|card| open_where_said(app, window, &card))
}

/// With the keyboard: for what is on the side panel, or what its list is at.
pub(crate) fn open_on_panel(app: &Rc<App>, window: &AppWindow) -> bool {
    marks::on_the_panel(window).is_some_and(|name| open_where_said(app, window, &name))
}

fn open_where_said(app: &Rc<App>, window: &AppWindow, name: &str) -> bool {
    let said = Signs::new(app).say(name) != Say::Nothing;
    if said {
        open(app, window, name);
    }
    said
}

/// Opens the sheet of what the window calls `name`, or without a name of what
/// is on the side panel. Nothing opens for what nobody else could ever read.
pub(crate) fn open(app: &Rc<App>, window: &AppWindow, name: &str) {
    let here = if name.is_empty() { marks::on_the_panel(window) } else { Some(name.to_owned()) };
    let Some(what) = here.and_then(|name| What::of(app, &name)) else { return };
    let below = match OPEN.take() {
        // Another artifact takes its place.
        Some((before, below)) if is_open(app) => {
            leave_behind(before);
            below
        }
        before => {
            before.into_iter().for_each(|(before, _)| leave_behind(before));
            Below {
                overlay: app.overlay.borrow().clone(),
                panel: window.get_artifact_panel_focused(),
                region: commands::keyboard_region(app, window),
            }
        }
    };
    if below.overlay == publications_view::OVERLAY {
        publications_view::covered();
    }
    let mut open = Open::new(app, what, wake);
    open.asks_who(app);
    OPEN.set(Some((open, below)));
    look_again(app);
    fill(app, window);
    commands::open_overlay(app, window, OVERLAY);
    people_view::settle(app, window);
}

/// The words beside the sign of `name`, or without a name of what is on the
/// side panel: that others changed it too is decided where both texts are, and
/// everything else in the sheet.
fn follow(app: &Rc<App>, window: &AppWindow, name: &str) {
    let here = if name.is_empty() { marks::on_the_panel(window) } else { Some(name.to_owned()) };
    let itself = here.map(|here| names::own(&here).unwrap_or(here)).unwrap_or_default();
    match marks::changed_apart(app, &itself) {
        // It asks there, unless an earlier version or a draft is in the way.
        Some(_) if name.is_empty() => artifact_panel::show_newer(app, window),
        Some(session) => artifact_panel::open_item(app, window, &itself, &session, None),
        None => open(app, window, name),
    }
}

pub(crate) fn close(app: &App, window: &AppWindow) {
    if is_open(app) {
        commands::close_overlay(app, window);
    }
}

/// Escape takes one thing back at a time: the question, what is typed, the
/// sheet.
pub(crate) fn escape(app: &App, window: &AppWindow) {
    if with(Open::steps_back) != Some(true) {
        return close(app, window);
    }
    look_again(app);
    fill(app, window);
}

/// What lay below is there again, and has the keyboard where it was. False
/// where somebody else sees to that.
pub(crate) fn give_back(app: &App, window: &AppWindow) -> bool {
    let Some((open, below)) = OPEN.take() else { return false };
    TYPING.with(slint::Timer::stop);
    leave_behind(open);
    drawn::clear(app, window);
    let panel = artifact_panel::is_open(window);
    match below.overlay.as_str() {
        "report" | crate::block_view::OVERLAY if panel => commands::open_overlay(app, window, &below.overlay),
        person::OVERLAY => return person::resume(app, window),
        publications_view::OVERLAY => return false,
        _ => {}
    }
    if below.panel && panel {
        window.invoke_focus_artifact_panel();
    } else if !commands::surface_takes_keyboard(window) {
        match below.region {
            "sidebar" => window.invoke_focus_sidebar(),
            "search" => window.invoke_focus_search(),
            "pane" => {
                artifacts_view::wake_tracking();
                app.focus_transcript();
            }
            _ => app.focus_composer(),
        }
    }
    true
}

/// What the person said is done also when they don't wait for it.
fn leave_behind(open: Open) {
    if open.is_busy() {
        LEFT.with_borrow_mut(|left| left.push(open));
    }
}

/// Takes in what arrived, and shows it.
fn settle(app: &App, window: &AppWindow) {
    finish(app, window);
    if !is_open(app) {
        // Something else was opened in its place.
        return OPEN.take().into_iter().for_each(|(open, _)| leave_behind(open));
    }
    if let Some(outcome) = with(Open::hears).flatten() {
        became(app, window, &outcome);
    }
    with(Open::takes_in);
    if with(|open| open.stands(app)).is_some_and(|stands| stands != Stands::There) {
        return over(app, window);
    }
    if with(|open| open.has_to_look()) == Some(true) {
        look_again(app);
    }
    ask_around(app);
    fill(app, window);
}

/// What the person did is done, or not.
fn became(app: &App, window: &AppWindow, outcome: &Outcome) {
    let told = with(|open| {
        let (note, stays) = open.becomes(app, outcome);
        count_at_once(app, open, outcome);
        (open.title.clone(), note, stays)
    });
    if let Some((title, note, false)) = told {
        close(app, window);
        tell(app, window, &title, &note);
    }
}

/// The sheet is not there to say it.
fn tell(app: &App, window: &AppWindow, title: &str, note: &Note) {
    if note.trouble {
        app.engine.borrow_mut().report_error(&format!("{title}: {}", note.text));
    } else {
        show_save_toast(window, &note.text);
    }
}

/// The cards say at once who can read it now.
fn count_at_once(app: &App, open: &Open, outcome: &Outcome) {
    let Outcome::Shared(shared) = outcome else { return };
    if let (Some(org), Some(sharing)) = (open.org(), &shared.sharing) {
        app.people.borrow_mut().sharing_is(org, sharing.clone());
    }
}

/// Tells what became of what was left behind, wherever the person is now.
fn finish(app: &App, window: &AppWindow) {
    let done: Vec<Open> = LEFT.with_borrow_mut(|left| left.extract_if(.., |open| open.is_done()).collect());
    for mut open in done {
        let outcome = open.hears().unwrap_or(Outcome::Failed(SharingProblem::Closed));
        let (mut note, unsaid) = open.becomes(app, &outcome);
        count_at_once(app, &open, &outcome);
        // What others do not see of it is worth more than who they are.
        if let Some(left_out) = open.left_out().filter(|_| unsaid && !note.trouble) {
            note.text = left_out;
        }
        tell(app, window, &open.title, &note);
    }
}

/// There is nothing left to decide about: the person may not read it any
/// more, or they left the organization, which they know.
fn over(app: &App, window: &AppWindow) {
    let why = with(|open| (open.stands(app) == Stands::Closed).then(|| open.why_closed())).flatten();
    close(app, window);
    if let Some(why) = why {
        show_save_toast(window, &why);
    }
}

/// What the sheet says of an organization and its people is asked there.
fn ask_around(app: &App) {
    let Some(wonders) = with(|open| open.wonders(&app.people.borrow())).flatten() else { return };
    let mut people = app.people.borrow_mut();
    if wonders.counts {
        people.count_members(&wonders.org);
    }
    if let Some(owner) = wonders.owner {
        people.look_at_member(&wonders.org, &owner);
    }
    for one in wonders.namesakes {
        people.look_closer(&wonders.org, &one);
    }
}

/// Something about the people changed, or about what they share.
pub(crate) fn people_changed(app: &App, window: &AppWindow, changes: &[PeopleChange]) {
    use PeopleChange::{Account, Artifact, Chats, Found, Person, Picture};
    marks::people_changed(app, window, changes);
    if changes.iter().any(|change| matches!(change, Account | Artifact(..) | Chats | Found | Person(_) | Picture(..))) {
        keep_up(app, window, changes.contains(&Account));
    }
}

/// Something about the person's own artifacts changed.
pub(crate) fn updates_changed(app: &App, window: &AppWindow) {
    on_panel(app, window);
    keep_up(app, window, false);
}

/// `connected`: an organization may be there again.
fn keep_up(app: &App, window: &AppWindow, connected: bool) {
    if is_open(app) {
        with(|open| open.keeps_up(app, connected));
        settle(app, window);
    }
}

fn fill(app: &App, window: &AppWindow) {
    if let Some(drawing) = with(|open| open.draws(app)) {
        drawn::draw(app, window, &drawing);
    }
}

/// Who was found before is filtered at once. The organization is asked when
/// the typing pauses.
fn look_later() {
    TYPING.with(|timer| timer.start(slint::TimerMode::SingleShot, PAUSE, || {
        crate::with_window(|app, window| {
            look_again(app);
            people_view::settle(app, window);
        });
    }));
}

/// Only where the artifact goes is anybody asked: a name that somebody types
/// here is nothing for their other organizations.
fn look_again(app: &App) {
    TYPING.with(slint::Timer::stop);
    let mut people = app.people.borrow_mut();
    if let Some((org, typed)) = with(|open| open.looks_for(&people)).flatten() {
        people.look_up_in(&org, &typed);
    }
}

fn act(run: impl FnOnce(&App, &mut Open)) {
    crate::with_window(|app, window| {
        if is_open(app) {
            with(|open| run(app, open));
            settle(app, window);
        }
    });
}

/// The same for what the person does on the sheet itself, which holds still
/// while it asks them something.
fn act_on(run: impl FnOnce(&App, &mut Open)) {
    act(|app, open| {
        if !open.asks {
            run(app, open);
        }
    });
}

/// Who can read it is for the person to say, or for whom they let do it. To
/// take it back from somebody is no sharing, but a decision like others.
fn go_on(app: &App, window: &AppWindow, next: Option<Next>) {
    let org = with(|open| open.org().cloned()).flatten();
    let may = |act| org.as_ref().map_or_else(control::at_their_word, |org| control::may(app, org, act));
    match next {
        Some(Next::Close) => return close(app, window),
        Some(Next::Ask) => {
            with(|open| open.asks = true);
        }
        Some(Next::Write(change)) if may(with(|open| open.act_of(&change)).unwrap_or(Act::Share)) => {
            with(|open| open.writes(app, change));
        }
        Some(Next::Stop) if may(Act::Decide) => {
            with(|open| open.stops(app));
        }
        _ => {}
    }
    fill(app, window);
}

pub(crate) fn wire(window: &AppWindow) {
    fn at(index: i32) -> Option<usize> {
        usize::try_from(index).ok()
    }
    let bridge = window.global::<ShareBridge>();
    bridge.bind_open(|name| crate::with_window(|app, window| open(app, window, &name)));
    bridge.bind_follow(|name| crate::with_window(|app, window| follow(app, window, &name)));
    bridge.bind_close(|| crate::with_window(|app, window| close(app, window)));
    bridge.bind_choose_place(|index| act_on(|_, open| open.goes_to(at(index))));
    bridge.bind_look_for(|text| {
        act_on(|_, open| open.types(&text));
        look_later();
    });
    bridge.bind_look_further(|| act_on(|app, open| {
        let mut people = app.people.borrow_mut();
        if open.org().is_some_and(|org| people.found().only.as_ref() == Some(org)) {
            people.look_further();
        }
    }));
    bridge.bind_move(|by| act_on(|_, open| open.moves(by)));
    bridge.bind_add(|index| {
        act_on(|app, open| open.adds(app, at(index)));
        crate::with_window(|app, _| look_again(app));
    });
    bridge.bind_choose_role(|person, choice| act_on(|_, open| open.chooses_for(at(person), at(choice))));
    bridge.bind_choose_audience(|index| act_on(|app, open| open.opens_to(app, at(index))));
    bridge.bind_choose_audience_role(|index| act_on(|_, open| open.lets_them(at(index))));
    bridge.bind_again_please(|| act_on(|app, open| open.asks_again(app)));
    bridge.bind_apply(|| crate::with_window(|app, window| {
        let next = with(|open| open.done()).flatten();
        go_on(app, window, next);
    }));
    bridge.bind_stop_sharing(|| crate::with_window(|app, window| {
        let next = with(|open| open.stop()).flatten();
        go_on(app, window, next);
    }));
    bridge.bind_answer(|yes| crate::with_window(|app, window| {
        let next = with(|open| open.answers(yes)).flatten();
        if !yes {
            // Whom they typed just before it asked is looked for now.
            look_again(app);
        }
        go_on(app, window, next);
    }));
}
