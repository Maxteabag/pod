//! Calls with teammates in the window. [`clarp_engine::people`] has the call.
//! What is here shows it on the stage that agents' calls have too: there is
//! one call at a time among all of them.

mod carrier;
mod pictures;
pub(crate) mod recording;
mod rings;
mod sign;
mod sound;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use clarp_core::audio::RecordingLease;
use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::Act;
use clarp_core::tr;
use clarp_engine::people::{CallOver, CallStage, LiveCall, OnTheLine, PeopleChange, Whose};
use clarp_presenter::people::{Shown, asked_for_call, call_note, call_status};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::model_sync::sync_model_rc;
use crate::{App, AppWindow, StageBridge, StagePerson, artifact_panel, commands, control, people_view, playback, view};

// i18n-screen: Call with a colleague

/// The mode of the stage while a teammate is talked with.
const MODE: &str = "person";
/// The page with the stage.
const PAGE: &str = "calls";
/// How large the portrait is in the bar.
const BAR_FACE: f32 = 30.;
/// Louder than this is somebody speaking.
const SPEAKS: f32 = 0.06;
/// How long it stands there that somebody hung up.
const ENDED: Duration = Duration::from_secs(3);

/// What the window keeps of a call.
#[derive(Default)]
struct Place {
    /// The microphone is the call's for as long as this is here.
    microphone: Option<RecordingLease>,
    /// Which call this is about.
    call: u64,
    /// The newest picture of oneself and of the other one.
    pictures: [Option<slint::Image>; 2],
    /// Where the person was before they came to the page with the call.
    from: SharedString,
    /// Says each second how long it goes on.
    clock: Option<slint::Timer>,
}

thread_local! {
    static PLACE: RefCell<Place> = RefCell::default();
    /// With whom the list of chats says that one talks.
    static LISTED: RefCell<Vec<(ChatKey, OnTheLine)>> = const { RefCell::new(Vec::new()) };
}

fn with<R>(run: impl FnOnce(&mut Place) -> R) -> R {
    PLACE.with_borrow_mut(run)
}

/// This app carries calls from now on, if it was built to.
pub(crate) fn begin(app: &App) {
    app.people.borrow_mut().set_calls(carrier::carrier());
}

/// A teammate is talked with, or was a moment ago.
pub(crate) fn is_shown(app: &App) -> bool {
    app.people.borrow().call().is_some()
}

/// Somebody calls or is talked with, so that the keys for that do something.
pub(crate) fn has_keys(app: &App) -> bool {
    let people = app.people.borrow();
    people.call().is_some() || !people.rings().is_empty()
}

/// A teammate is talked with, and no agent can be.
pub(crate) fn is_talking() -> bool {
    crate::app().is_some_and(|app| app.people.borrow().is_in_call())
}

/// Whether `chat` is with somebody who can be called.
pub(crate) fn can_call(app: &App, chat: &ChatKey) -> bool {
    app.people.borrow().can_call(chat)
}

// ---- what the person does

/// A button of the stage, the bar, the card of somebody who rings, or of a
/// teammate's chat. False for one that is about a call with agents.
pub(crate) fn act(app: &Rc<App>, window: &AppWindow, action: &str, about: &str) -> bool {
    let teammate = || app.chat_named(about).filter(ChatKey::is_teammate);
    match action {
        "call" | "video" => {
            if let Some(chat) = teammate() {
                start(app, window, &chat, action == "video");
            }
        }
        "answer" | "answer-unseen" => {
            if let Some(chat) = teammate() {
                answer(app, window, &chat, action == "answer");
            }
        }
        "decline" => {
            if let Some(chat) = teammate() {
                decline(app, window, &chat);
            }
        }
        _ if !is_shown(app) => return false,
        "open" => open_page(app, window),
        "end" => end(app, window),
        "again" => again(app, window),
        _ => change(app, window, action),
    }
    true
}

/// A shortcut, or a line of the command palette. False when there is nothing
/// for it to do.
pub(crate) fn run(app: &Rc<App>, window: &AppWindow, action: &str) -> bool {
    let first = app.people.borrow().rings().first().map(|ring| ring.chat.clone());
    match (action, first) {
        ("call-person" | "video-call-person", _) => {
            let Some(chat) = app.active_teammate().filter(|chat| can_call(app, chat)) else { return false };
            start(app, window, &chat, action == "video-call-person");
        }
        ("answer-call", Some(chat)) => answer(app, window, &chat, true),
        // What rings is declined before what goes on is ended.
        ("end-call", Some(chat)) => decline(app, window, &chat),
        ("end-call", None) if is_shown(app) => end(app, window),
        ("mute-call", _) if is_talking() => change(app, window, "mute"),
        ("call-camera", _) if is_talking() => change(app, window, "camera"),
        ("delete-recording", _) => return recording::ask_for_last(app, window),
        _ => return false,
    }
    true
}

/// Whoever agrees has the question before them. The keyboard can get to what
/// lies behind a dialog or the command palette, and nobody means that.
pub(crate) fn can_be_read(app: &App, window: &AppWindow) -> bool {
    control::is_remote() || !(window.get_switcher_open() || commands::has_a_dialog(app, window))
}

fn change(app: &Rc<App>, window: &AppWindow, action: &str) {
    let Some((chat, muted, speaker, camera)) = app.people.borrow().call().map(|call| (call.chat.clone(), call.muted, call.speaker, call.camera)) else { return };
    // Whoever drives this window may close the microphone and the camera. To
    // open them is for the person, or for whom they let call for them. Whether
    // the call becomes text is a decision, and a yes waits for their own word.
    let may = match action {
        "mute" if !muted => true,
        "camera" if camera => true,
        "speaker" => true,
        "mute" | "camera" => control::may_in(app, &chat, Act::Call),
        "yes" => control::may_in_at_their_word(app, &chat, Act::Decide),
        _ => control::may_in(app, &chat, Act::Decide),
    };
    if !may {
        return;
    }
    if action == "yes" && !can_be_read(app, window) {
        return;
    }
    {
        let mut people = app.people.borrow_mut();
        match action {
            "mute" => people.mute_call(!muted),
            "camera" => people.call_camera(!camera),
            "speaker" => people.call_speaker(!speaker),
            "yes" | "no" => people.answer_in_call(action == "yes"),
            "turn-off" => people.stop_transcribing(),
            _ => return,
        }
    }
    people_view::settle(app, window);
    sync(app, window);
}

/// Calls somebody. Somebody who is calling is answered instead.
pub(crate) fn start(app: &Rc<App>, window: &AppWindow, chat: &ChatKey, video: bool) {
    let rings = app.people.borrow().rings().iter().any(|ring| ring.chat == *chat);
    if rings {
        return answer(app, window, chat, video);
    }
    if !control::may_in(app, chat, Act::Call) {
        return;
    }
    if is_talking() || control::talks_with_agents() {
        // i18n: Calls page, error: you asked for a call while you are in one
        return app.engine.borrow_mut().report_error(&tr!("You are already in a call."));
    }
    app.people.borrow_mut().hang_up();
    if takes_microphone(app) {
        let calls = app.people.borrow_mut().start_call(chat, video);
        begun(app, window, calls);
    }
}

/// Takes the call of somebody who rings. Any other call is left for it.
pub(crate) fn answer(app: &Rc<App>, window: &AppWindow, chat: &ChatKey, camera: bool) {
    let Some(video) = app.people.borrow().rings().iter().find(|ring| ring.chat == *chat).map(|ring| ring.video) else { return };
    if !control::may_in(app, chat, Act::Call) {
        return;
    }
    control::leave_agents();
    if takes_microphone(app) {
        let answers = app.people.borrow_mut().answer_call(chat, video && camera);
        begun(app, window, answers);
    }
}

pub(crate) fn decline(app: &Rc<App>, window: &AppWindow, chat: &ChatKey) {
    if !control::may_in(app, chat, Act::Call) {
        return;
    }
    app.people.borrow_mut().decline_call(chat);
    people_view::settle(app, window);
    sync(app, window);
}

/// Hangs up, or puts away what is said about a call that is over.
pub(crate) fn end(app: &Rc<App>, window: &AppWindow) {
    let goes_on = app.people.borrow().call().filter(|call| !call.is_over()).map(|call| call.chat.clone());
    if goes_on.is_some_and(|chat| !control::may_in(app, &chat, Act::Call)) {
        return;
    }
    app.people.borrow_mut().hang_up();
    people_view::settle(app, window);
    sync(app, window);
}

fn again(app: &Rc<App>, window: &AppWindow) {
    let over = app.people.borrow().call().filter(|call| call.is_over()).map(|call| (call.chat.clone(), call.video));
    if let Some((chat, video)) = over {
        start(app, window, &chat, video);
    }
}

/// A call goes on now, or else the microphone is free again.
fn begun(app: &Rc<App>, window: &AppWindow, goes_on: bool) {
    if goes_on {
        open_page(app, window);
    } else if !is_talking() {
        with(|place| place.microphone = None);
    }
    people_view::settle(app, window);
    sync(app, window);
}

/// One microphone for everything in the app. False when it is in use.
fn has_microphone() -> bool {
    with(|place| {
        if place.microphone.is_some() {
            return true;
        }
        let mut lease = RecordingLease::new(None);
        let taken = lease.acquire(PAGE);
        place.microphone = taken.then_some(lease);
        taken
    })
}

/// The same, and it is said when it is not free.
fn takes_microphone(app: &App) -> bool {
    let taken = has_microphone();
    if !taken {
        // i18n: Recordings and calls, error when something else in the app holds the microphone
        app.engine.borrow_mut().report_error(&tr!("Microphone in use"));
    }
    taken
}

fn open_page(app: &Rc<App>, window: &AppWindow) {
    // What fills the window would stand over the page.
    artifact_panel::leave_fullscreen(window);
    playback::leave_fullscreen(window);
    if window.get_surface() != PAGE {
        with(|place| place.from = window.get_surface());
        crate::commands::show_voice_page(window, PAGE);
        crate::motion::sync(app, window);
    }
    let bridge = window.global::<StageBridge>();
    bridge.set_wants_keyboard(bridge.get_wants_keyboard().wrapping_add(1));
}

/// The page with the call goes with it.
fn leave_page(app: &Rc<App>, window: &AppWindow) {
    let from = with(|place| std::mem::take(&mut place.from));
    if window.get_surface() == PAGE && !from.is_empty() && (!crate::commands::run(app, window, &from) || window.get_surface() == PAGE) {
        crate::commands::run(app, window, "chats");
    }
}

// ---- what the person sees

/// Something was heard of teammates.
pub(crate) fn people_changed(app: &Rc<App>, window: &AppWindow, changes: &[PeopleChange]) {
    for change in changes {
        if let PeopleChange::Missed { chat, video } = change {
            rings::missed(app, window, chat, *video);
        }
    }
    let concerned = |change: &PeopleChange| matches!(change, PeopleChange::Call | PeopleChange::CallSeen | PeopleChange::Picture(..) | PeopleChange::Person(_) | PeopleChange::Account);
    if changes.iter().any(concerned) {
        sync(app, window);
    }
}

fn elapsed(call: &LiveCall) -> SharedString {
    let Some(since) = call.since else { return SharedString::new() };
    let seconds = since.elapsed().as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes:02}:{seconds:02}") }.into()
}

/// Brings the stage, the bar and the cards in line with what goes on.
pub(crate) fn sync(app: &Rc<App>, window: &AppWindow) {
    rings::sync(app, window);
    follow(app, window);
    let now = app.people.borrow().on_the_line();
    if LISTED.with_borrow(|listed| *listed != now) {
        LISTED.set(now);
        app.refresh_chat_list(window);
    }
}

fn follow(app: &Rc<App>, window: &AppWindow) {
    let bridge = window.global::<StageBridge>();
    let id = app.people.borrow().call().map(LiveCall::id);
    let Some(id) = id else {
        if bridge.get_mode() == MODE {
            with(|place| *place = Place { from: std::mem::take(&mut place.from), ..Place::default() });
            clear(&bridge);
            leave_page(app, window);
        }
        return;
    };
    if with(|place| std::mem::replace(&mut place.call, id)) != id {
        with(|place| place.pictures = [None, None]);
        keep_the_clock();
    }
    take_pictures(app);
    sign::follow(app, window);
    let people = app.people.borrow();
    let Some(call) = people.call() else { return };
    let (stage, chat) = (call.stage(), call.chat.clone());
    let person = people.person(&chat);
    let name = person.as_ref().map(|person| person.name.to_owned()).unwrap_or_default();
    let organization = person.as_ref().map(|person| person.organization.name.clone()).unwrap_or_default();
    let asked = call.asked_by().map(|agent| {
        // Where both called at once it can be the other one's call.
        let mine = call.call().zip(person.as_ref()).map_or(call.outgoing, |(kept, person)| kept.caller == *person.organization.me());
        asked_for_call(agent, &name, mine)
    });
    let (status, warns) = call_status(&Shown {
        stage: &stage,
        name: &name,
        organization: &organization,
        outgoing: call.outgoing,
        muted: call.muted,
        them: call.them,
        trouble: call.trouble,
    });
    let over = match &stage {
        CallStage::Over(why) => Some(why.clone()),
        _ => None,
    };
    bridge.set_mode(MODE.into());
    bridge.set_problem("".into());
    bridge.set_busy(false);
    bridge.set_status(status.into());
    bridge.set_warns(warns);
    bridge.set_elapsed(elapsed(call));
    bridge.set_muted(call.muted);
    bridge.set_speaker(call.speaker);
    bridge.set_camera(call.camera);
    bridge.set_level(call.levels.1);
    bridge.set_over(over.is_some());
    bridge.set_again(call.outgoing && matches!(over, Some(CallOver::Declined | CallOver::NotAnswered | CallOver::NotConnected | CallOver::Lost | CallOver::Refused(_))));
    bridge.set_asked(asked.unwrap_or_default().into());
    bridge.set_sign(call.sign());
    bridge.set_note(call.note().map(|note| call_note(note, &name)).unwrap_or_default().into());
    bridge.set_asks(call.asks());
    bridge.set_answer_lost(call.is_answer_lost());
    let (camera, speaks, muted) = (call.them.is_some_and(|them| them.camera), call.levels.1 > SPEAKS, call.them.is_some_and(|them| them.muted));
    let (mine_on, hung_up) = (call.camera, over == Some(CallOver::HungUp));
    drop(people);
    let portrait = people_view::portrait(app, &chat, bridge.get_face());
    bridge.set_small(people_view::portrait(app, &chat, BAR_FACE));
    let (mine, theirs) = with(|place| (place.pictures[0].clone().filter(|_| mine_on && over.is_none()), place.pictures[1].clone().filter(|_| camera && over.is_none())));
    let them = StagePerson {
        session: app.name_for(&chat).into(),
        initial: view::initial(&name),
        name: name.into(),
        portrait,
        speaking: speaks,
        muted,
        camera_on: camera,
        has_video: theirs.is_some(),
        video: theirs.unwrap_or_default(),
        ..StagePerson::default()
    };
    sync_model_rc(&bridge.get_people(), vec![them], |people| bridge.set_people(people));
    bridge.set_mine(StagePerson { has_video: mine.is_some(), camera_on: mine_on, video: mine.unwrap_or_default(), ..StagePerson::default() });
    if over.is_some() {
        with(|place| (place.microphone, place.clock) = (None, None));
    } else {
        // Nobody asked for it when the app came back into its call.
        has_microphone();
    }
    if hung_up {
        // There is nothing to do about it, so nobody has to put it away.
        slint::Timer::single_shot(ENDED, move || crate::with_window(|app, window| put_away(app, window, id)));
    }
}

fn put_away(app: &Rc<App>, window: &AppWindow, id: u64) {
    if app.people.borrow().call().is_some_and(|call| call.id() == id && call.is_over()) {
        end(app, window);
    }
}

fn clear(bridge: &StageBridge<'_>) {
    bridge.set_mode("".into());
    for set in [StageBridge::set_status, StageBridge::set_elapsed, StageBridge::set_asked, StageBridge::set_note] {
        set(bridge, SharedString::new());
    }
    for set in [StageBridge::set_sign, StageBridge::set_asks, StageBridge::set_over, StageBridge::set_again, StageBridge::set_warns, StageBridge::set_answer_lost, StageBridge::set_camera] {
        set(bridge, false);
    }
    bridge.set_level(0.);
    bridge.set_small(slint::Image::default());
    bridge.set_mine(StagePerson::default());
    if bridge.get_people().row_count() > 0 {
        bridge.set_people(ModelRc::new(VecModel::default()));
    }
}

fn take_pictures(app: &App) {
    for whose in [Whose::Mine, Whose::Theirs] {
        let picture = app.people.borrow_mut().call_picture(whose);
        if let Some(picture) = picture {
            with(|place| place.pictures[whose as usize] = Some(pictures::image(&picture, whose == Whose::Mine)));
        }
    }
}

fn keep_the_clock() {
    let clock = slint::Timer::default();
    clock.start(slint::TimerMode::Repeated, Duration::from_secs(1), || crate::with_window(sync));
    with(|place| place.clock = Some(clock));
}

/// The app closes: nobody is left talking to somebody who is gone.
pub(crate) fn leave(app: &App) {
    app.people.borrow_mut().leave_calls();
    with(|place| *place = Place::default());
}
