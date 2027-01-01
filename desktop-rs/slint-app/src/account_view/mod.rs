//! The Account page: the member's picture, name and a few words, which every
//! organization keeps for itself, the organizations on this computer, and the
//! member's new devices.

mod picture;

use crate::control::bindings::*;
use std::cell::RefCell;
use std::rc::Rc;

use clarp_core::org_client::{Act, OrgKey, OwnSetting, ProfileChange, Standing};
use clarp_engine::people::{Organization, OwnWish, PeopleChange};
use clarp_presenter::people as presenter;
use slint::ComponentHandle;

use crate::model_sync::{sync_model_rc, sync_strings};
use crate::org_view::account::{self as organizations, Belongs, Page as Place};
use crate::{
    AccountBridge, AccountDevice, AccountOrganization, AccountResult, App, AppWindow, SettingRow, avatar_view,
    commands, control, people_view, settings_view, view,
};

pub(crate) use picture::{dropped, hovered, paste, pasted};

// i18n-screen: Account page

pub(crate) const OVERLAY: &str = "account";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Words {
    name: String,
    bio: String,
}

#[derive(Default)]
struct Page {
    /// Whose copy of the profile is shown.
    key: Option<OrgKey>,
    /// What the person wrote and did not save yet.
    written: Option<Words>,
    /// What the fields hold.
    shown: Words,
    /// The profile was being saved when it was drawn last.
    saving: bool,
    /// All organizations were asked to take it, and say how that went.
    everywhere: bool,
    /// A picture is being cut to its size.
    preparing: bool,
    /// What was wrong with the file itself.
    no_picture: String,
    /// The organization the person was asked about.
    leaving: Option<OrgKey>,
}

thread_local! {
    static PAGE: RefCell<Page> = RefCell::default();
}

pub(crate) fn is_open(app: &App) -> bool {
    app.overlay.borrow().as_str() == OVERLAY
}

pub(crate) fn open(app: &Rc<App>, window: &AppWindow) {
    let bridge = window.global::<AccountBridge>();
    bridge.set_name("".into());
    bridge.set_bio("".into());
    bridge.set_drop_here(false);
    PAGE.set(Page { key: organizations::on_screen(app), ..Page::default() });
    for org in organizations::mine(app) {
        app.people.borrow_mut().look_at_account(&org.key);
    }
    fill(app, window);
    commands::open_overlay(app, window, OVERLAY);
    people_view::settle(app, window);
}

pub(crate) fn close(app: &App, window: &AppWindow) {
    if is_open(app) {
        commands::close_overlay(app, window);
    }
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
    profile(app, &bridge, &mine, &mut page);
    PAGE.set(page);
}

/// The organizations, and the devices that wait in them.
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
    let device = |org: &Belongs, device: presenter::NewDevice| AccountDevice {
        id: device_id(&org.key, &device.id).into(),
        name: device.name.into(),
        note: [if mine.len() > 1 { org.name.as_str() } else { "" }, &device.note].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ").into(),
    };
    let devices = known().flat_map(|(org, known)| presenter::new_devices(&known.devices).into_iter().map(move |new| device(org, new)));
    sync_model_rc(&bridge.get_devices(), devices.collect(), |model| bridge.set_devices(model));
    let refused = known().find_map(|(_, known)| known.account.device_problem.clone());
    bridge.set_device_problem(refused.unwrap_or_default().into());

    let results = known().filter(|_| page.everywhere).map(|(org, known)| {
        let outcome = presenter::outcome(&org.name, &known.account);
        AccountResult { organization: org.name.as_str().into(), text: outcome.text.into(), failed: outcome.failed }
    });
    sync_model_rc(&bridge.get_results(), results.collect(), |model| bridge.set_results(model));

    let asked = page.leaving.as_ref().and_then(|key| known().find(|(org, _)| org.key == *key));
    bridge.set_leaving(asked.map(|(org, _)| org.key.to_string()).unwrap_or_default().into());
    bridge.set_leaving_note(asked.map(|(org, known)| presenter::leaving(&org.name, known.link, &known.devices)).unwrap_or_default().into());
}

/// The name of a device that no other organization's has.
fn device_id(key: &OrgKey, device: &str) -> String {
    format!("{key} {device}")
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

    // What was written is what the organization has now.
    if page.saving && !account.saving && account.problem.is_none() {
        page.written = None;
    }
    page.saving = account.saving;
    let saved = member.map(|member| Words { name: member.name.clone(), bio: member.bio.clone() }).unwrap_or_default();
    let words = page.written.clone().unwrap_or_else(|| saved.clone());
    if page.shown != words {
        bridge.set_name(words.name.as_str().into());
        bridge.set_bio(words.bio.as_str().into());
        bridge.set_filled(bridge.get_filled().wrapping_add(1));
        page.shown.clone_from(&words);
    }
    bridge.set_changed(!change(&words, &saved).is_empty());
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
    bridge.set_upload(sent.or(page.preparing.then_some(0.)).unwrap_or(-1.));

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
    bridge.set_devices_problem(page.key.as_ref().and_then(|key| people.decided_problem(key)).unwrap_or_default().into());

    let waits = known.filter(|known| known.waits);
    bridge.set_waiting(waits.map(|known| presenter::waiting(&known.devices)).unwrap_or_default().into());
    bridge.set_fresh_offered(waits.is_some_and(|known| presenter::starts_fresh(&known.devices)));
}

/// What is different from what the organization has.
fn change(words: &Words, saved: &Words) -> ProfileChange {
    let new = |written: &str, saved: &str| (written.trim() != saved.trim()).then(|| written.trim().to_owned());
    ProfileChange { name: new(&words.name, &saved.name), bio: new(&words.bio, &saved.bio) }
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

/// What decides who reads the member's chats is for them to say, or for whom
/// they let do it.
fn by_the_member(run: impl FnOnce(&Rc<App>, &OrgKey)) {
    act(|app, key| {
        if control::may(app, key, Act::Decide) {
            run(app, key);
        }
    });
}

fn saved(org: &Organization) -> Words {
    let member = org.profile.as_ref().map(|profile| &profile.member);
    member.map(|member| Words { name: member.name.clone(), bio: member.bio.clone() }).unwrap_or_default()
}

fn save() {
    let words = PAGE.with_borrow_mut(|page| {
        page.everywhere = false;
        page.shown.clone()
    });
    act(|app, key| {
        let changed = app.people.borrow().organization(key).map(|org| change(&words, &saved(org)));
        if let Some(changed) = changed.filter(|changed| !changed.is_empty()) {
            app.people.borrow_mut().save_profile(key, changed);
        }
    });
}

fn save_everywhere() {
    let words = PAGE.with_borrow_mut(|page| {
        page.everywhere = true;
        page.shown.clone()
    });
    act(|app, key| {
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
        close(app, window);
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
    bridge.bind_edited(|name, bio| turn(|page| {
        page.shown = Words { name: name.into(), bio: bio.into() };
        page.written = Some(page.shown.clone());
        page.everywhere = false;
    }));
    bridge.bind_save(save);
    bridge.bind_save_everywhere(save_everywhere);
    bridge.bind_choose_picture(picture::choose);
    bridge.bind_paste_picture(picture::paste);
    bridge.bind_remove_picture(|| act(|app, key| app.people.borrow_mut().remove_picture(key)));
    bridge.bind_approve_device(|id| act(|app, _| {
        let found = organizations::mine(app).into_iter().find_map(|org| {
            let device = id.strip_prefix(&format!("{} ", org.key))?.to_owned();
            Some((org.key, device))
        });
        // It can wait in another organization than the one whose profile is
        // shown, and there the member lets others do other things.
        if let Some((key, device)) = found.filter(|(key, _)| control::may(app, key, Act::Decide)) {
            app.people.borrow_mut().approve_device(&key, &device);
        }
    }));
    bridge.bind_start_fresh(|| by_the_member(|app, key| app.people.borrow_mut().start_fresh(key)));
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
    bridge.bind_set_transcribe(|index| by_the_member(|app, key| {
        let Some(standing) = app.people.borrow().standing(key) else { return };
        let choices = presenter::standing_choices(&standing);
        let answer = match usize::try_from(index).ok().and_then(|index| choices.get(index)).map(|choice| choice.value) {
            Some("always") => Standing::Always,
            Some("ask") => Standing::Ask,
            Some("off") => Standing::Off,
            _ => return,
        };
        app.people.borrow_mut().answer_standing(key, answer);
    }));
    bridge.bind_open_devices(|open| by_the_member(move |app, key| {
        app.people.borrow_mut().decide(key, OwnWish::Setting(OwnSetting::NewDevices(open)));
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(name: &str, bio: &str) -> Words {
        Words { name: name.into(), bio: bio.into() }
    }

    #[test]
    fn only_what_is_different_is_saved() {
        let saved = words("alice", "Release planning");
        assert!(change(&words("alice ", "Release planning"), &saved).is_empty(), "a space is no change");
        let changed = change(&words("alice a.", "Release planning"), &saved);
        assert_eq!((changed.name.as_deref(), changed.bio), (Some("alice a."), None), "the phone may have changed the rest");
        assert_eq!(change(&words("alice", ""), &saved).bio.as_deref(), Some(""), "it can be taken away");
    }

    #[test]
    fn devices_of_two_organizations_are_never_taken_for_each_other() {
        let (alpha, beta) = (OrgKey::new("org-alpha", "https://alpha.example.test"), OrgKey::new("org-beta", "https://beta.example.test"));
        assert_ne!(device_id(&alpha, "dev_phone"), device_id(&beta, "dev_phone"));
    }
}
