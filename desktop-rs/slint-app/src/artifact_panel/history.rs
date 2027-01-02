//! What the artifact on the side panel was before, wherever it is kept: the
//! list of its versions beside it, the one that is looked at in the viewer
//! that it has now, bringing one back, and keeping what the person wrote.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clarp_core::org_client::Act;
use clarp_core::tr;
use clarp_core::versions::{Version, VersionPage};
use clarp_engine::{TextOf, Unsaved};
use clarp_engine::history::{History, HistoryProblem, Outcome};
use clarp_presenter::history::reading::{Coming, Leave, Move, Reading, around};
use clarp_presenter::history::{self as words, Choice, Kept, Notice};
use serde_json::Value;
use slint::{ComponentHandle, SharedString};
use tokio::runtime::Handle;

use super::{canvas, differences, show_save_toast, viewer};
use crate::control::bindings::*;
use crate::people_view::{names, rows, things};
use crate::platform::runtime;
use crate::{App, AppWindow, ArtifactPanelBridge, control};

mod compare;
mod drawn;
mod of;
mod rival;
mod unsaved;

pub(super) use compare::{Against, against, compared_again};
pub(super) use unsaved::{reverted, save, write_soon, written};
use drawn::show;
use of::Of;
use rival::Rival;

/// Before this nobody is told that they wait.
const SLOW: Duration = Duration::from_millis(400);
/// A computer that did not tell of a new version by then is asked.
const LATE: Duration = Duration::from_secs(1);

// i18n-screen: artifact versions

/// The artifact on the panel, and what the person does with its versions.
struct Place {
    of: Of,
    history: History,
    reading: Reading,
    /// What the window calls what is on the panel, and which version that is.
    /// 0 for unknown.
    name: String,
    mounted: u64,
    /// The newest version that the list was read for.
    asked: u64,
    /// The newest one when the person was last told of something.
    told: u64,
    /// How the viewer stood before another version came into it.
    stood: Option<(SharedString, bool)>,
    /// The version that a draft was written on, or that it is held against in
    /// a clash. None for the one on the panel.
    base: Option<u64>,
    /// Somebody else changed the same words, and the person has not chosen
    /// yet.
    clash: bool,
    /// What they wrote and dropped.
    dropped: Option<Unsaved>,
    /// What they wrote that is being saved, and where it waits until then.
    saving: Option<(TextOf, String)>,
    /// The text of a version, for the differences.
    beside: Option<(u64, SharedString)>,
    /// What others read, who changed it at the same time as it was changed
    /// here.
    rival: Option<Rival>,
    /// What it is called where it is shared, and the last version that is the
    /// same there.
    sent: Option<(String, u64)>,
    /// Since when the person waits.
    since: Option<Instant>,
    /// They want to write in what they wait for.
    writes_soon: bool,
    /// Where they were when they asked for something.
    from: (SharedString, SharedString),
}

thread_local! {
    static PLACE: RefCell<Option<Place>> = const { RefCell::new(None) };
}

/// Nothing that opens or closes the panel runs inside.
fn with<R>(run: impl FnOnce(&mut Place) -> R) -> Option<R> {
    PLACE.with_borrow_mut(|place| place.as_mut().map(run))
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

impl Place {
    fn new(of: Of, runtime: Handle) -> Self {
        Self {
            of,
            history: History::new(runtime, wake),
            reading: Reading::default(),
            name: String::new(),
            mounted: 0,
            asked: 0,
            told: 0,
            stood: None,
            base: None,
            clash: false,
            dropped: None,
            saving: None,
            beside: None,
            rival: None,
            sent: None,
            since: None,
            writes_soon: false,
            from: Default::default(),
        }
    }

    fn page(&self) -> Option<&VersionPage> {
        self.history.versions().map(|versions| &versions.page)
    }

    /// What is known of version `number`: at least that.
    fn version(&self, number: u64) -> Version {
        let known = self.page().and_then(|page| page.version(number)).cloned();
        known.unwrap_or_else(|| Version { number, ..Version::default() })
    }

    fn is_busy(&self) -> bool {
        self.history.versions().is_some_and(|versions| versions.busy)
    }

    /// The artifact itself is on the panel, in version `number` or a later
    /// one.
    fn has(&self, number: u64) -> bool {
        self.mounted >= number && names::own(&self.name).is_none()
    }

    /// The person waits from now on. They are told so when it takes long.
    fn waits(&mut self) {
        self.since = Some(Instant::now());
        slint::Timer::single_shot(SLOW + Duration::from_millis(20), || crate::with_window(|app, window| show(app, window)));
    }

    fn says(&mut self, notice: Notice) {
        self.reading.notice = Some(notice);
    }

    fn failed(&mut self, why: HistoryProblem) {
        let notice = words::notice(&Outcome::Failed(why), &VersionPage::default(), self.of.kept());
        self.says(notice);
    }
}

/// The version that counts now.
fn newest(app: &App, of: &Of) -> u64 {
    let told = of.newest(app);
    with(|place| place.history.current()).unwrap_or_default().max(told)
}

/// Asks whoever keeps it today: the person may have signed in again since.
/// False when nobody can be asked.
fn ensure(app: &App) -> bool {
    let Some(source) = with(|place| place.of.clone()).and_then(|of| of.source(app)) else { return false };
    with(|place| if place.history.versions().is_some() { place.history.through(source) } else { place.history.open(source) }).is_some()
}

/// What the engine was told is drawn with the rest.
fn draw_the_rest(app: &App) {
    let changes = app.engine.borrow_mut().pump();
    if !changes.is_empty() {
        app.refresh(&changes);
    }
}

pub(super) fn bind(bridge: &ArtifactPanelBridge<'_>) {
    fn act_here(run: impl FnOnce(&App, &AppWindow)) {
        crate::with_window(|app, window| act(app, window, run));
    }
    bridge.bind_toggle_history(|| act_here(toggle));
    bridge.bind_show_version(|number| act_here(|app, window| look(app, window, u64::try_from(number).unwrap_or_default())));
    bridge.bind_step_version(|delta| act_here(|app, window| step(app, window, delta)));
    bridge.bind_more_versions(|| act_here(more));
    bridge.bind_answer_version(|index| act_here(|app, window| answer(app, window, index)));
}

/// Does what the person asked for, and draws what came of it.
fn act(app: &App, window: &AppWindow, run: impl FnOnce(&App, &AppWindow)) {
    if !super::is_open(window) {
        return;
    }
    with(|place| place.from = (window.get_surface(), window.get_overlay()));
    run(app, window);
    arrived(app, window);
    show(app, window);
    draw_the_rest(app);
    let bridge = window.global::<ArtifactPanelBridge>();
    if bridge.get_open() && !bridge.get_editing() {
        window.invoke_focus_artifact_panel();
    }
}

/// Something is on the panel now. It is told again each time that it is drawn
/// anew.
pub(super) fn opened(app: &App, window: &AppWindow) {
    opened_in(app, window, None);
}

/// `drawn`: the version that is on the panel already.
fn opened_in(app: &App, window: &AppWindow, drawn: Option<u64>) {
    let read = viewer::current_id();
    let Some(of) = Of::read(app, &read) else { return closed(app, window) };
    let number = names::number(&read);
    let mounted = number.or(drawn).unwrap_or_else(|| of.newest(app));
    let first = with(|place| place.of == of) != Some(true);
    if first {
        unsaved::leave_behind(PLACE.take());
        let mut place = unsaved::come_back(&of).unwrap_or_else(|| Place::new(of, runtime::handle()));
        if names::own(&read).is_some() {
            place.reading.looking = Some(place.version(mounted));
        }
        PLACE.set(Some(place));
    }
    let stood = with(|place| {
        if place.name != read {
            place.name = read;
            place.reading.coming = None;
            place.reading.looking.take_if(|looking| number != Some(looking.number));
        }
        place.mounted = mounted;
        (place.base, place.clash) = (None, false);
        // What is read next to another version is read in the same way.
        let oldest = place.page().is_some_and(|page| !page.more && around(page, mounted).0.is_none());
        place.stood.take().map(|(tab, expanded)| (if oldest && tab == "diff" { "preview".into() } else { tab }, expanded))
    });
    let bridge = window.global::<ArtifactPanelBridge>();
    if let Some((tab, expanded)) = stood.flatten() {
        bridge.set_toolbar_expanded(expanded);
        if bridge.get_has_source() {
            bridge.set_tab(tab);
        }
    }
    unsaved::put_back(app, window);
    rows::drop_unused(app);
    keep_up(app);
    if first {
        rival::shows_both(window);
    }
    show(app, window);
    unsaved::write_now(app, window);
}

/// What is on the panel has no versions, or nothing is there.
pub(super) fn closed(app: &App, window: &AppWindow) {
    unsaved::leave_behind(PLACE.take());
    show(app, window);
}

/// Something was heard of artifacts, of teammates or of agents' pictures.
pub(crate) fn changed() {
    if PLACE.with_borrow(Option::is_some) || !viewer::current_id().is_empty() {
        wake();
    }
}

/// Reads the list once a version is there that is not in it.
fn keep_up(app: &App) {
    rival::keep_up(app);
    let Some(of) = with(|place| place.of.clone()) else { return };
    let told = of.newest(app);
    let (read, wanted) = with(|place| {
        let counts = told.max(place.history.current());
        // To undo something now would go over what somebody made since.
        if let Some(notice) = place.reading.notice.as_mut().filter(|_| counts > place.told) {
            notice.choices.retain(|choice| !matches!(choice, Choice::Undo(_)));
        }
        let read = place.history.versions().is_some();
        (read, if read { told > place.asked.max(place.history.current()) } else { told > 1 || place.reading.open })
    })
    .unwrap_or_default();
    if wanted && ensure(app) {
        with(|place| {
            place.asked = told;
            if read {
                place.history.again();
            }
        });
    }
    with(|place| {
        let bare = place.reading.looking.as_ref().filter(|looking| looking.at_ms == 0).map(|looking| looking.number);
        if let Some(number) = bare {
            place.reading.looking = Some(place.version(number));
        }
    });
}

/// Takes in what arrived.
fn settle(app: &App, window: &AppWindow) {
    unsaved::finish(app, window);
    let taken = with(|place| {
        place.rival.iter_mut().for_each(Rival::pump);
        (place.history.pump(), place.history.take_outcome())
    });
    let (changed, outcome) = taken.unwrap_or_default();
    if let Some(outcome) = outcome {
        became(app, window, &outcome);
    }
    let read = viewer::current_id();
    let of = Of::read(app, &read);
    if with(|place| place.of.clone()) != of {
        // What was before is only there beside what it is now.
        if names::own(&read).is_some() {
            super::close(app, window);
            return show_save_toast(window, &words::why(&HistoryProblem::Closed, Kept::Own));
        }
        let drawn = with(|place| (place.name == read && place.mounted > 0).then_some(place.mounted)).flatten();
        return opened_in(app, window, drawn);
    }
    let Some(of) = of else { return };
    let ended = with(|place| place.history.versions().is_some_and(|versions| versions.problem == Some(HistoryProblem::Closed)));
    if let Of::Shared { org, id } = &of
        && changed
        && ended == Some(true)
    {
        // Whoever reads it there hears that it ended, and closes the panel.
        app.people.borrow_mut().open_artifact(org, id);
    }
    if is_live(app, window) {
        let newest = of.newest(app);
        with(|place| place.mounted = newest);
    }
    keep_up(app);
    arrived(app, window);
    show(app, window);
    unsaved::write_now(app, window);
    draw_the_rest(app);
}

/// What is on the panel changes with its artifact, as the person's own
/// reports, forms and layouts do. A text stays as it is while they write in
/// it.
fn is_live(app: &App, window: &AppWindow) -> bool {
    let read = viewer::current_id();
    let itself = with(|place| place.name == read && matches!(&place.of, Of::Own { id, .. } if *id == read));
    let bridge = window.global::<ArtifactPanelBridge>();
    itself == Some(true)
        && (matches!(bridge.get_mode().as_str(), "form" | "native_ui") || (!bridge.get_editing() && viewer::report_is_current(app, window, &read)))
}

/// What became of what the person did.
fn became(app: &App, window: &AppWindow, outcome: &Outcome) {
    unsaved::settle_text(app, with(|place| place.saving.take()).flatten(), outcome);
    let current = with(|place| {
        let mut notice = words::notice(outcome, place.page().unwrap_or(&VersionPage::default()), place.of.kept());
        if let Outcome::Restored { number, .. } = outcome
            && place.page().is_some_and(|page| page.versions.first().is_some_and(|last| last.number >= page.current && last.restored_from != Some(*number)))
        {
            // Somebody made another one right after.
            notice.choices.clear();
        }
        place.says(notice);
        place.since = None;
        place.told = place.history.current();
        place.told
    })
    .unwrap_or_default();
    match outcome {
        Outcome::Restored { .. } | Outcome::Same { .. } => {
            with(|place| place.reading.selected = None);
            go_to(app, window, current);
        }
        Outcome::Saved { current: saved, with: others } => {
            canvas::take_draft(window);
            // What is on the panel is that version, unless somebody else's
            // changes are in it too.
            with(|place| (place.base, place.clash) = (others.is_none().then_some(*saved), false));
            go_to(app, window, current);
        }
        Outcome::Clash { current, .. } => {
            with(|place| (place.base, place.clash) = (Some(*current), true));
            let bridge = window.global::<ArtifactPanelBridge>();
            bridge.set_editing(false);
            bridge.set_tab("diff".into());
        }
        Outcome::Decided { mine, .. } => {
            rival::decided(window, *mine, current);
            go_to(app, window, current);
        }
        Outcome::Outrun { .. } | Outcome::Failed(_) => {}
    }
}

/// Shows what counts, which is version `number` or a later one, once it is
/// here.
fn go_to(app: &App, window: &AppWindow, number: u64) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let stood = (bridge.get_tab(), bridge.get_toolbar_expanded());
    let of = with(|place| {
        if place.has(number) {
            (place.reading.looking, place.reading.coming) = (None, None);
            return None;
        }
        place.reading.coming = Some(Coming::Newest(number));
        place.stood = Some(stood);
        place.waits();
        Some(place.of.clone())
    });
    match of.flatten() {
        Some(Of::Shared { org, id }) => things::show_newest(app, window, &names::name(&org, &id), number),
        Some(of @ Of::Own { .. }) if of.newest(app) < number => slint::Timer::single_shot(LATE, late),
        _ => {}
    }
}

/// The computer did not tell of the new version by itself.
fn late() {
    crate::with_window(|app, _| {
        let waits = with(|place| matches!((&place.of, place.reading.coming), (Of::Own { .. }, Some(Coming::Newest(_)))));
        if waits == Some(true) {
            app.engine.borrow_mut().load_updates();
            crate::pump_now(app);
        }
    });
}

/// The person went on to something else, or writes somewhere else.
fn is_elsewhere(app: &App, window: &AppWindow) -> bool {
    let here = (window.get_surface(), window.get_overlay());
    with(|place| place.from != here) == Some(true)
        || app.active_report().composer_focused
        || window.get_search_focused()
        || window.get_sidebar_focused()
        || window.get_switcher_open()
}

/// Shows what the person waits for, if it is here.
fn arrived(app: &App, window: &AppWindow) {
    let Some((of, coming)) = with(|place| place.reading.coming.map(|coming| (place.of.clone(), coming))).flatten() else { return };
    let give_up = |why: Option<HistoryProblem>| {
        with(|place| {
            (place.reading.coming, place.stood, place.writes_soon) = (None, None, false);
            if let Some(why) = why {
                place.failed(why);
            }
        });
    };
    if let Coming::Newest(number) = coming
        && with(|place| place.has(number)) == Some(true)
    {
        with(|place| (place.reading.looking, place.reading.coming, place.stood) = (None, None, None));
        return;
    }
    if is_elsewhere(app, window) {
        return give_up(None);
    }
    match coming {
        Coming::Newest(number) => match &of {
            Of::Own { id, session, .. } if of.newest(app) >= number => {
                with(|place| (place.reading.looking, place.reading.coming) = (None, None));
                viewer::open_item(app, window, id, session, None);
            }
            // It could not be read, which was said.
            Of::Shared { org, id } if !things::awaits(org, id) => give_up(None),
            _ => {}
        },
        Coming::Earlier(number) => {
            let shown = with(|place| {
                let shown = place.history.versions()?.shown.as_ref().filter(|shown| shown.number == number)?;
                Some((shown.row.clone(), shown.problem.clone()))
            });
            match shown.flatten() {
                Some((Some(row), _)) => show_version(app, window, &of, number, row),
                Some((None, None)) => {}
                Some((None, why)) => give_up(why),
                None => give_up(None),
            }
        }
        Coming::Before(number) => {
            let list = with(|place| {
                let versions = place.history.versions()?;
                Some((around(&versions.page, number).0, versions.reading, versions.page.more, versions.problem.clone()))
            });
            match list.flatten() {
                Some((Some(older), ..)) => look(app, window, older),
                Some((None, true, ..)) => {}
                Some((None, false, true, None)) => {
                    with(|place| place.history.more());
                }
                Some((None, false, _, why)) => give_up(why),
                None => give_up(None),
            }
        }
    }
}

/// Puts an earlier version on the panel, in the viewer that it had.
fn show_version(app: &App, window: &AppWindow, of: &Of, number: u64, row: Value) {
    let name = of.version(number);
    let bridge = window.global::<ArtifactPanelBridge>();
    let stood = (bridge.get_tab(), bridge.get_toolbar_expanded());
    with(|place| {
        place.reading.looking = Some(place.version(number));
        place.reading.coming = None;
        place.stood = Some(stood);
        place.history.look_at_current();
    });
    let put = match of {
        Of::Own { id, .. } => app.engine.borrow_mut().show_earlier(&name, id, row),
        Of::Shared { org, id } => rows::put_version(app, org, id, number, row),
    };
    if put {
        viewer::open_item(app, window, &name, &name, None);
    }
    if viewer::current_id() != name {
        with(|place| {
            (place.reading.looking, place.stood) = (None, None);
            if !put {
                place.failed(HistoryProblem::Lost);
            }
        });
    }
}

/// What the person wrote is not dropped for another version.
fn keeps_a_draft(window: &AppWindow) -> bool {
    let dirty = window.global::<ArtifactPanelBridge>().get_dirty();
    if dirty {
        // i18n: keep unsaved edits until the user chooses Save or Revert
        show_save_toast(window, &tr!("Save or revert edits before switching versions."));
    }
    dirty
}

/// The person chose version `number`.
fn look(app: &App, window: &AppWindow, number: u64) {
    let Some(of) = with(|place| place.of.clone()) else { return };
    if number == 0 || keeps_a_draft(window) {
        return;
    }
    if number >= newest(app, &of) {
        return back(app, window);
    }
    if !ensure(app) {
        return;
    }
    let name = of.version(number);
    with(|place| {
        place.history.look_at_current();
        place.reading.notice = None;
        place.reading.selected = Some(number);
        if place.name == name {
            // It was read until somebody made a newer one.
            place.reading.looking = Some(place.version(number));
            place.reading.coming = None;
        } else {
            place.reading.coming = Some(Coming::Earlier(number));
            place.waits();
            place.history.look_at(number, &name);
        }
    });
}

/// Back to the version that counts.
fn back(app: &App, window: &AppWindow) {
    with(|place| place.reading.notice = None);
    newest_again(app, window);
}

fn newest_again(app: &App, window: &AppWindow) {
    let Some(of) = with(|place| place.of.clone()) else { return };
    let number = newest(app, &of);
    with(|place| {
        place.history.look_at_current();
        (place.reading.selected, place.reading.coming) = (None, None);
    });
    go_to(app, window, number);
}

/// One version back or forward, from the one that is read or is on its way.
fn step(app: &App, window: &AppWindow, delta: i32) {
    let Some(of) = with(|place| place.of.clone()) else { return };
    if keeps_a_draft(window) {
        return;
    }
    let newest = newest(app, &of);
    let known = with(|place| {
        let at = match place.reading.coming {
            Some(Coming::Earlier(number)) => number,
            _ => place.mounted,
        };
        let (older, newer) = place.page().map(|page| around(page, at)).unwrap_or_default();
        let more = place.page().is_none_or(|page| page.more || page.versions.is_empty());
        (at, older, newer, more)
    });
    let Some((at, older, newer, more)) = known else { return };
    match if delta < 0 { older } else { newer } {
        Some(number) => look(app, window, number),
        None if delta < 0 && more && ensure(app) => {
            with(|place| {
                place.history.more();
                place.reading.coming = Some(Coming::Before(at));
                place.waits();
            });
        }
        None if delta > 0 && at < newest => back(app, window),
        None => {}
    }
}

/// Opens the list of versions, or closes it.
fn toggle(app: &App, window: &AppWindow) {
    let Some(of) = with(|place| place.of.clone()) else { return };
    let open = window.global::<ArtifactPanelBridge>().get_history_open();
    if !open && !ensure(app) {
        return;
    }
    let told = of.newest(app);
    with(|place| {
        place.reading.open = !open;
        place.reading.selected = None;
        if !open {
            place.asked = told;
            if place.history.versions().is_some_and(|versions| versions.problem.is_some()) {
                place.history.again();
            }
        }
    });
}

/// Reads older versions, or asks again for what could not be read.
fn more(app: &App, _: &AppWindow) {
    if ensure(app) {
        with(|place| {
            let older = place.page().is_some_and(|page| page.more || page.versions.is_empty());
            if older { place.history.more() } else { place.history.again() }
        });
    }
}

/// What the person chose on the line over what they read: one of its two
/// answers, or to put it away.
fn answer(app: &App, window: &AppWindow, index: i32) {
    let Some(of) = with(|place| place.of.clone()) else { return };
    let may_change = of.may_change(app);
    let line = with(|place| place.reading.line(place.page().unwrap_or(&VersionPage::default()), may_change, &chrono::Local::now())).flatten();
    if index == 2 {
        with(|place| place.reading.notice.take_if(|notice| !notice.stays));
        return;
    }
    let choice = usize::try_from(index).ok().and_then(|at| line?.choices.get(at).copied());
    match choice {
        Some(Choice::Restore(number) | Choice::Undo(number) | Choice::Anyway(number)) => restore(app, window, number),
        Some(Choice::Current) => back(app, window),
        Some(Choice::Look) => {
            with(|place| {
                if let Some(notice) = &mut place.reading.notice {
                    notice.choices.retain(|choice| matches!(choice, Choice::Anyway(_)));
                }
            });
            newest_again(app, window);
        }
        Some(choice @ (Choice::Mine | Choice::Theirs | Choice::Draft)) => unsaved::choose(app, window, choice),
        None => {}
    }
}

/// Gives one of these answers, if the line over the artifact offers it.
fn answered(app: &App, window: &AppWindow, wanted: fn(&Choice) -> bool) -> bool {
    let at = with(|place| place.reading.notice.as_ref()?.choices.iter().position(wanted)).flatten();
    if let Some(at) = at {
        act(app, window, |app, window| answer(app, window, at as i32));
    }
    at.is_some()
}

/// The history says that the person did it. So they do it themselves, or an
/// agent that uses this app for them where an organization keeps the artifact.
fn may_act(app: &App, window: &AppWindow) -> bool {
    match things::keeper_of_panel(window) {
        Some(org) => control::may(app, &org, Act::Decide),
        None => control::by_a_person(),
    }
}

/// Makes version `number` the one that counts. Nothing is lost, so nobody is
/// asked whether they are sure.
fn restore(app: &App, window: &AppWindow, number: u64) {
    let Some(of) = with(|place| place.of.clone()) else { return };
    let ready = with(|place| !place.is_busy() && place.history.current() > 0);
    if ready != Some(true) || !of.may_change(app) || keeps_a_draft(window) || !may_act(app, window) || !ensure(app) {
        return;
    }
    with(|place| {
        place.reading.notice = None;
        place.waits();
        place.history.restore(number);
    });
}

/// What Escape leaves first. False when that is the panel.
pub(super) fn leave(app: &App, window: &AppWindow) -> bool {
    match with(|place| place.reading.leaves()) {
        Some(Leave::Notice) => act(app, window, |_, _| {
            with(|place| place.reading.notice = None);
        }),
        Some(Leave::Earlier) => act(app, window, back),
        Some(Leave::List) => act(app, window, toggle),
        Some(Leave::Nothing) | None => return false,
    }
    true
}

/// The keys of the versions. False for every other.
pub(super) fn key(app: &App, window: &AppWindow, action: Option<&str>, chord: &str) -> bool {
    let Some(of) = with(|place| place.of.clone()) else { return false };
    let bridge = window.global::<ArtifactPanelBridge>();
    match action {
        Some("viewer-history") if bridge.get_has_history() || bridge.get_history_open() => {
            act(app, window, toggle);
            return true;
        }
        Some("viewer-restore") => {
            if answered(app, window, |choice| matches!(choice, Choice::Draft)) {
                return true;
            }
            let (may_change, current) = (of.may_change(app), newest(app, &of));
            let number = with(|place| place.reading.brings_back(place.page().unwrap_or(&VersionPage::default()), may_change, current)).flatten();
            if let Some(number) = number {
                act(app, window, |app, window| restore(app, window, number));
            }
            return number.is_some();
        }
        Some("newer-version") if answered(app, window, |choice| matches!(choice, Choice::Look)) => return true,
        Some("viewer-theirs") => return answered(app, window, |choice| matches!(choice, Choice::Theirs)),
        Some("viewer-save") => return answered(app, window, |choice| matches!(choice, Choice::Mine)),
        _ => {}
    }
    if !bridge.get_history_open() {
        return false;
    }
    let to = match chord {
        "Up" | "K" => Move::Up,
        "Down" | "J" => Move::Down,
        "Home" | "G" => Move::First,
        "End" | "Shift+G" => Move::Last,
        "Return" => {
            let chosen = with(|place| place.reading.selected).flatten();
            if let Some(number) = chosen {
                act(app, window, |app, window| look(app, window, number));
            }
            return true;
        }
        _ => return false,
    };
    act(app, window, |app, window| {
        let moved = with(|place| {
            let page = place.page().cloned().unwrap_or_default();
            place.reading.go(&page, place.mounted, to)
        });
        if moved == Some(false) && matches!(to, Move::Down | Move::Last) {
            more_below(app, window);
        }
    });
    true
}

/// The keys are at the end of what is known.
fn more_below(app: &App, window: &AppWindow) {
    if with(|place| place.page().is_some_and(|page| page.more)) == Some(true) {
        more(app, window);
    }
}

/// Something is being kept or is on its way, and would take the place of
/// what is written now.
pub(super) fn is_busy() -> bool {
    with(|place| place.is_busy() || place.reading.coming.is_some()) == Some(true)
}

/// The person writes, so what was said before is over.
pub(super) fn begins_to_write(app: &App, window: &AppWindow) {
    with(|place| place.reading.notice.take_if(|notice| !notice.stays));
    show(app, window);
}

/// They stopped, and can be asked again.
pub(super) fn stops_writing(app: &App, window: &AppWindow) {
    show(app, window);
}

/// The line over the artifact asks about what others read.
pub(crate) fn asks_about_others(window: &AppWindow) -> bool {
    with(|place| place.apart(rival::writes(window)).is_some()) == Some(true)
}

/// The person looks at what was before, or is on their way from it.
pub(crate) fn looks_back() -> bool {
    with(|place| place.reading.looking.is_some() || place.reading.coming.is_some()) == Some(true)
}

/// The person's own artifact is on the panel as it was when it was opened,
/// and a newer version is there.
pub(crate) fn behind(app: &App, window: &AppWindow) -> bool {
    let itself = with(|place| (matches!(place.of, Of::Own { .. }) && names::own(&place.name).is_none()).then(|| (place.of.clone(), place.mounted)));
    itself.flatten().is_some_and(|(of, mounted)| mounted > 0 && mounted < of.newest(app) && !is_live(app, window))
}

/// The person asked for the newest version of what the panel shows.
pub(crate) fn show_newer(app: &App, window: &AppWindow) {
    act(app, window, |app, window| {
        if !keeps_a_draft(window) {
            back(app, window);
        }
    });
}

/// Whether the person can only look at what the window calls `name`.
pub(super) fn only_looked_at(app: &App, name: &str) -> bool {
    if names::own(name).is_some() {
        return true;
    }
    let Some(of) = Of::read(app, name) else { return false };
    let earlier = with(|place| place.of == of && place.reading.looking.as_ref().is_some_and(|looking| names::number(name) == Some(looking.number)));
    !of.may_change(app) || (matches!(of, Of::Shared { .. }) && (!of.is_text(app) || earlier == Some(true)))
}
