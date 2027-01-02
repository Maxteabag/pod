//! The Account page: the member's picture, name and a few words, which every
//! organization keeps for itself, the organizations on this computer, and the
//! member's devices.

mod devices;
mod picture;
mod words;

use crate::control::bindings::*;
use std::cell::RefCell;
use std::rc::Rc;

use clarp_core::org_client::{Act, OrgKey, OwnSetting, ProfileChange, Standing};
use clarp_engine::people::{Organization, OwnWish, PeopleChange};
use clarp_presenter::people as presenter;
use slint::ComponentHandle;

use self::words::{Words, Written};
use crate::commands::Below;
use crate::model_sync::{sync_model_rc, sync_strings};
use crate::org_view::account::{self as organizations, Belongs, Page as Place};
use crate::{
    AccountBridge, AccountOrganization, AccountResult, App, AppWindow, SettingRow, avatar_view, commands, control,
    people_view, settings_view, view,
};

pub(crate) use picture::{dropped, hovered, paste, pasted, whose};

// i18n-screen: Account page

pub(crate) const OVERLAY: &str = "account";

#[derive(Default)]
struct Page {
    /// Whose copy of the profile is shown.
    key: Option<OrgKey>,
    /// What the person wrote and did not save yet.
    written: Option<Written>,
    /// What the fields hold.
    shown: Words,
    /// What was sent last.
    sent: Words,
    /// The profile was being saved when it was drawn last.
    saving: bool,
    /// All organizations were asked to take it, and say how that went.
    everywhere: bool,
    /// What was wrong with the file itself.
    no_picture: String,
    /// The organization the person was asked about.
    leaving: Option<OrgKey>,
    /// The device they were asked about, by the name that the window has for it.
    signing_out: Option<String>,
}

thread_local! {
    static PAGE: RefCell<Page> = RefCell::default();
    /// What it was opened over.
    static BELOW: RefCell<Below> = RefCell::default();
}

pub(crate) fn is_open(app: &App) -> bool {
    app.overlay.borrow().as_str() == OVERLAY
}

pub(crate) fn open(app: &Rc<App>, window: &AppWindow) {
    for org in organizations::mine(app) {
        app.people.borrow_mut().look_at_account(&org.key);
    }
    // What somebody is writing on it stays.
    if !is_open(app) {
        BELOW.set(Below::now(app, window));
        show(app, window, Page { key: organizations::on_screen(app), ..Page::default() });
    }
    people_view::settle(app, window);
}

fn show(app: &Rc<App>, window: &AppWindow, page: Page) {
    let bridge = window.global::<AccountBridge>();
    bridge.set_name("".into());
    bridge.set_bio("".into());
    bridge.set_drop_here(false);
    PAGE.set(Page { shown: Words::default(), ..page });
    fill(app, window);
    commands::open_overlay(app, window, OVERLAY);
}

/// Something opens over the page.
pub(crate) fn put_aside() -> Below {
    let (page, below) = (PAGE.take(), BELOW.take());
    Below::dialog(below.panel(), move |_, window| {
        if let Some(app) = crate::app() {
            BELOW.set(below);
            show(&app, window, page);
        }
    })
}

pub(crate) fn close(app: &App, window: &AppWindow) {
    if is_open(app) {
        commands::close_overlay(app, window);
    }
}

/// What it was opened over is there again.
pub(crate) fn give_back(app: &App, window: &AppWindow) -> bool {
    BELOW.take().show(app, window);
    true
}

/// The page closes for what it leads to.
fn make_way(app: &App, window: &AppWindow) {
    let below = BELOW.take();
    close(app, window);
    below.leave(app, window);
}

/// Something about the member or their organizations changed.
pub(crate) fn refresh(app: &Rc<App>, window: &AppWindow, changes: &[PeopleChange]) {
    if !changes.iter().any(|change| matches!(change, PeopleChange::Account | PeopleChange::Picture(..))) {
        return;
    }
    if is_open(app) {
        fill(app, window);
    }
    // Their picture stands at the top of Settings.
    settings_view::show(app, window);
}

/// The member's own row in Settings. None without an organization: there is
/// nothing to see behind it then.
pub(crate) fn setting(app: &Rc<App>) -> Option<SettingRow> {
    let mine = organizations::mine(app);
    let key = organizations::on_screen(app).or_else(|| mine.first().map(|org| org.key.clone()))?;
    let portrait = portrait(app, &key);
    let people = app.people.borrow();
    let profile = people.organization(&key).and_then(|org| org.profile.as_ref());
    let name = profile.map(|profile| profile.member.name.trim()).filter(|name| !name.is_empty()).map(str::to_owned);
    // i18n: Settings, the row that opens your own page when your name is not known yet (noun)
    let name = name.unwrap_or_else(|| clarp_core::tr!("Account"));
    let names: Vec<_> = mine.iter().map(|org| org.name.as_str()).collect();
    Some(SettingRow {
        kind: "action".into(),
        id: OVERLAY.into(),
        initial: view::initial(&name),
        label: name.into(),
        // i18n: Settings, what the row with your name and picture opens
        description: clarp_core::tr!("Your picture, name and organizations").into(),
        detail: names.join(", ").into(),
        portrait,
        scope: clarp_presenter::settings_layout::SettingScope::Client.wire().into(),
        ..SettingRow::default()
    })
}

/// The member's picture in `key`.
fn portrait(app: &App, key: &OrgKey) -> slint::Image {
    let me = app.people.borrow().organization(key).map(|org| org.me().clone());
    me.map(|me| people_view::picture_of(app, key, &me, avatar_view::sizes(app).card)).unwrap_or_default()
}

fn fill(app: &Rc<App>, window: &AppWindow) {
    let mine = organizations::mine(app);
    let mut page = PAGE.take();
    let belongs = |key: &OrgKey| mine.iter().any(|org| org.key == *key);
    if !page.key.as_ref().is_some_and(belongs) {
        // It was left, and what was written was for it.
        page = Page { key: mine.first().map(|org| org.key.clone()), shown: page.shown, ..Page::default() };
    }
    page.leaving = page.leaving.filter(belongs);
    let bridge = window.global::<AccountBridge>();
    list(app, &bridge, &mine, &page);
    devices::fill(app, &bridge, &mine, &mut page);
    profile(app, &bridge, &mine, &mut page);
    PAGE.set(page);
}

/// The organizations, and what is asked before one of them is left.
fn list(app: &Rc<App>, bridge: &AccountBridge<'_>, mine: &[Belongs], page: &Page) {
    let people = app.people.borrow();
    let row = |org: &Belongs| {
        let known = people.organization(&org.key);
        let state = known.map(|known| {
            let since = known.since.elapsed();
            if let Some(wait) = presenter::settles_in(known.link, since) {
                people_view::again_in(wait, PeopleChange::Account);
            }
            presenter::belongs(known.link, since, known.waits)
        }).unwrap_or_default();
        AccountOrganization {
            id: org.key.to_string().into(),
            name: org.name.as_str().into(),
            letter: org.letters.as_str().into(),
            color: org.color,
            address: org.address.as_str().into(),
            role: org.role.as_str().into(),
            state: state.state.into(),
            trouble: state.trouble,
            signed_out: state.signed_out,
        }
    };
    sync_model_rc(&bridge.get_organizations(), mine.iter().map(row).collect(), |model| bridge.set_organizations(model));

    let known = || mine.iter().filter_map(|org| people.organization(&org.key).map(|known| (org, known)));
    let results = known().filter(|_| page.everywhere).map(|(org, known)| {
        let outcome = presenter::outcome(&org.name, &known.account);
        AccountResult { organization: org.name.as_str().into(), text: outcome.text.into(), failed: outcome.failed }
    });
    sync_model_rc(&bridge.get_results(), results.collect(), |model| bridge.set_results(model));

    let asked = page.leaving.as_ref().and_then(|key| known().find(|(org, _)| org.key == *key));
    bridge.set_leaving(asked.map(|(org, _)| org.key.to_string()).unwrap_or_default().into());
    let note = asked.map(|(org, known)| {
        let computers = people.acting_hosts(&org.key);
        presenter::leaving(&org.name, known.link, &known.devices, &computers, known.abilities.spares_computers)
    });
    bridge.set_leaving_note(note.unwrap_or_default().into());
}

/// The copy of the profile that is shown.
fn profile(app: &Rc<App>, bridge: &AccountBridge<'_>, mine: &[Belongs], page: &mut Page) {
    sync_strings(&bridge.get_profile_names(), mine.iter().map(|org| &org.name), |model| bridge.set_profile_names(model));
    sync_strings(&bridge.get_profile_ids(), mine.iter().map(|org| org.key.to_string()), |model| bridge.set_profile_ids(model));
    let at = mine.iter().position(|org| Some(&org.key) == page.key.as_ref());
    bridge.set_profile_index(at.map_or(-1, |at| at as i32));
    bridge.set_portrait(page.key.as_ref().map(|key| portrait(app, key)).unwrap_or_default());

    let people = app.people.borrow();
    let known = page.key.as_ref().and_then(|key| people.organization(key));
    let profile = known.and_then(|known| known.profile.as_ref());
    let member = profile.map(|profile| &profile.member);
    let nothing = clarp_engine::people::Account::default();
    let account = known.map_or(&nothing, |known| &known.account);

    let saved = member.map(|member| Words { name: member.name.clone(), bio: member.bio.clone() }).unwrap_or_default();
    // What was sent is what the organization has now, and what was typed since
    // stands on top of it.
    if page.saving && !account.saving && account.problem.is_none() {
        page.written.take_if(|written| written.words() == page.sent);
        page.written.iter_mut().for_each(|written| written.stands_on(&saved));
    }
    if account.outrun {
        // They were told, so the next time it is what they want.
        page.written.iter_mut().for_each(|written| written.stands_on(&saved));
    }
    page.saving = account.saving;
    if profile.is_some() {
        page.written.iter_mut().for_each(|written| written.follow(&saved));
    }
    let words = page.written.as_ref().map_or_else(|| saved.clone(), Written::words);
    if page.shown != words {
        bridge.set_name(words.name.as_str().into());
        bridge.set_bio(words.bio.as_str().into());
        bridge.set_filled(bridge.get_filled().wrapping_add(1));
        page.shown.clone_from(&words);
    }
    bridge.set_changed(!words.change(&saved).is_empty());
    bridge.set_initial(view::initial(if words.name.trim().is_empty() { "?" } else { &words.name }));
    bridge.set_email(profile.map(|profile| profile.email.as_str()).unwrap_or_default().into());
    bridge.set_has_profile(profile.is_some());
    bridge.set_has_picture(member.is_some_and(|member| member.picture.is_some()));

    let note = match (known, mine.is_empty()) {
        (Some(known), _) => presenter::profile_note(&known.name, known.link, known.since.elapsed()),
        // i18n: Account page, instead of a profile while you belong to no organization
        (None, true) => Some(clarp_core::tr!("Join an organization to write to teammates and share with them.")),
        (None, false) => None,
    };
    bridge.set_editable(profile.is_some() && note.is_none());
    bridge.set_profile_note(note.unwrap_or_default().into());
    bridge.set_saving(account.saving);
    // Each organization says for itself what was wrong.
    let problem = account.problem.clone().filter(|_| !page.everywhere).unwrap_or_default();
    bridge.set_problem(problem.into());
    let problem = account.picture_problem.clone().filter(|_| !page.everywhere).unwrap_or_else(|| page.no_picture.clone());
    bridge.set_picture_problem(problem.into());
    let sent = account.upload.map(|(sent, size)| sent as f32 / size.max(1) as f32);
    let made = page.key.as_ref().is_some_and(picture::is_made);
    bridge.set_upload(sent.or(made.then_some(0.)).unwrap_or(-1.));

    let standing = page.key.as_ref().and_then(|key| people.standing(key));
    bridge.set_transcripts_offered(standing.is_some());
    if let Some((known, standing)) = known.zip(standing) {
        let choices = presenter::standing_choices(&standing);
        sync_strings(&bridge.get_transcribe_choices(), choices.iter().map(|choice| &choice.label), |model| bridge.set_transcribe_choices(model));
        bridge.set_transcribe_index(choices.iter().position(|choice| choice.current).map_or(-1, |at| at as i32));
        bridge.set_transcribe_note(presenter::standing_note(&standing, &known.name).unwrap_or_default().into());
        bridge.set_transcribe_problem(people.standing_problem(&known.key).unwrap_or_default().into());
    }

    let open = page.key.as_ref().and_then(|key| people.own_settings(key)).and_then(|own| own.new_devices);
    bridge.set_devices_offered(open.is_some());
    bridge.set_devices_open(open == Some(true));
    let refused = page.key.as_ref().and_then(|key| people.decided_problem(key));
    let about_devices = refused.filter(|(wish, _)| matches!(wish, OwnWish::Setting(OwnSetting::NewDevices(_))));
    bridge.set_devices_problem(about_devices.map(|(_, why)| why).unwrap_or_default().into());

    let waits = known.filter(|known| known.waits);
    bridge.set_waiting(waits.map(|known| presenter::waiting(&known.devices)).unwrap_or_default().into());
    bridge.set_fresh_offered(waits.is_some_and(|known| presenter::starts_fresh(&known.devices)));
}

/// Changes what the page shows, and draws it.
fn turn(change: impl FnOnce(&mut Page)) {
    crate::with_window(|app, window| {
        PAGE.with_borrow_mut(change);
        fill(app, window);
    });
}

/// Does something with the organization whose profile is shown.
fn act(run: impl FnOnce(&Rc<App>, &OrgKey)) {
    crate::with_window(|app, window| {
        let key = PAGE.with_borrow_mut(|page| {
            page.no_picture.clear();
            page.key.clone()
        });
        if let Some(key) = key {
            run(app, &key);
        }
        fill(app, window);
        people_view::settle(app, window);
    });
}

/// The organization the window calls `id`.
fn named(app: &Rc<App>, id: &str) -> Option<OrgKey> {
    organizations::mine(app).into_iter().map(|org| org.key).find(|key| key.to_string() == id)
}

/// The same where whoever acts `may` decide for the member.
fn act_if(may: fn(&App, &OrgKey, Act) -> bool, run: impl FnOnce(&Rc<App>, &OrgKey)) {
    act(|app, key| {
        if may(app, key, Act::Decide) {
            run(app, key);
        }
    });
}

/// What others see of the member is for them to say, or for whom they leave
/// that to.
fn decides(run: impl FnOnce(&Rc<App>, &OrgKey)) {
    act_if(control::may, run);
}

/// What decides who reads the member's chats is for them to say. An agent
/// does it once they said so.
fn at_their_word(run: impl FnOnce(&Rc<App>, &OrgKey)) {
    act_if(control::may_at_their_word, run);
}

fn saved(org: &Organization) -> Words {
    let member = org.profile.as_ref().map(|profile| &profile.member);
    member.map(|member| Words { name: member.name.clone(), bio: member.bio.clone() }).unwrap_or_default()
}

fn save() {
    decides(|app, key| {
        let Some(saved) = app.people.borrow().organization(key).map(saved) else { return };
        let (changed, against) = PAGE.with_borrow_mut(|page| {
            page.everywhere = false;
            page.sent.clone_from(&page.shown);
            (page.shown.change(&saved), page.written.as_mut().and_then(|written| written.goes_out(&saved)))
        });
        if changed.is_empty() {
            return;
        }
        let mut people = app.people.borrow_mut();
        match against {
            Some(revision) => people.save_profile_over(key, changed, revision),
            None => people.save_profile(key, changed),
        }
    });
}

fn save_everywhere() {
    act(|app, key| {
        // All of them take it, or none.
        if !organizations::mine(app).iter().all(|org| control::may(app, &org.key, Act::Decide)) {
            return;
        }
        let words = PAGE.with_borrow_mut(|page| {
            page.everywhere = true;
            page.sent.clone_from(&page.shown);
            page.shown.clone()
        });
        let whole = ProfileChange { name: Some(words.name), bio: Some(words.bio) };
        app.people.borrow_mut().save_everywhere(key, whole);
    });
}

fn leave(id: &str) {
    crate::with_window(|app, window| {
        if named(app, id).is_some_and(|key| !control::may(app, &key, Act::Decide)) {
            return;
        }
        // Only what the person was asked about.
        let asked = PAGE.with_borrow_mut(|page| page.leaving.take());
        if let Some(key) = named(app, id).filter(|key| asked.as_ref() == Some(key)) {
            organizations::leave(app, window, &key);
        }
        fill(app, window);
        people_view::settle(app, window);
    });
}

/// Goes on to the Organization page.
fn go(id: Option<&str>, place: Place) {
    crate::with_window(|app, window| {
        let key = id.map(|id| named(app, id));
        // Named, and not among them any more.
        if key.as_ref().is_some_and(Option::is_none) {
            return;
        }
        make_way(app, window);
        organizations::visit(app, window, key.flatten().as_ref(), place);
    });
}

pub(crate) fn wire(window: &AppWindow) {
    let bridge = window.global::<AccountBridge>();
    bridge.bind_open(|| crate::with_window(open));
    bridge.bind_close(|| crate::with_window(|app, window| close(app, window)));
    bridge.bind_choose_profile(|index| crate::with_window(|app, window| {
        let key = usize::try_from(index).ok().and_then(|at| organizations::mine(app).into_iter().nth(at)).map(|org| org.key);
        PAGE.with_borrow_mut(|page| {
            if key.is_some() && key != page.key {
                *page = Page { key, shown: std::mem::take(&mut page.shown), ..Page::default() };
            }
        });
        fill(app, window);
    }));
    bridge.bind_edited(|name, bio| crate::with_window(|app, window| {
        PAGE.with_borrow_mut(|page| {
            let revision = || {
                let people = app.people.borrow();
                page.key.as_ref().and_then(|key| people.organization(key)?.profile.as_ref()).map_or(0, |profile| profile.member.revision)
            };
            let mut written = page.written.take().unwrap_or_else(|| Written::new(&page.shown, revision()));
            written.types(&name, &bio);
            page.shown = written.words();
            page.written = Some(written);
            page.everywhere = false;
        });
        fill(app, window);
    }));
    bridge.bind_save(save);
    bridge.bind_save_everywhere(save_everywhere);
    bridge.bind_choose_picture(picture::choose);
    bridge.bind_paste_picture(picture::paste);
    bridge.bind_remove_picture(|| decides(|app, key| app.people.borrow_mut().remove_picture(key)));
    devices::wire(&bridge);
    bridge.bind_start_fresh(|| at_their_word(|app, key| app.people.borrow_mut().start_fresh(key)));
    bridge.bind_open_organization(|id| go(Some(&id), Place::Last));
    bridge.bind_sign_in(|id| go(Some(&id), Place::SignIn));
    bridge.bind_ask_leave(|id| crate::with_window(|app, window| {
        let key = named(app, &id);
        PAGE.with_borrow_mut(|page| page.leaving = key);
        fill(app, window);
    }));
    bridge.bind_leave(|id| leave(&id));
    bridge.bind_join(|| go(None, Place::Join));
    // Nobody agrees in the member's place.
    bridge.bind_set_transcribe(|index| decides(move |app, key| {
        let Some(standing) = app.people.borrow().standing(key) else { return };
        let choices = presenter::standing_choices(&standing);
        let answer = match usize::try_from(index).ok().and_then(|index| choices.get(index)).map(|choice| choice.value) {
            Some("always") => Standing::Always,
            Some("ask") => Standing::Ask,
            Some("off") => Standing::Off,
            _ => return,
        };
        // A yes waits for the member's own word.
        if answer != Standing::Always || control::may_at_their_word(app, key, Act::Decide) {
            app.people.borrow_mut().answer_standing(key, answer);
        }
    }));
    bridge.bind_open_devices(|open| at_their_word(move |app, key| {
        app.people.borrow_mut().decide(key, OwnWish::Setting(OwnSetting::NewDevices(open)));
    }));
}
