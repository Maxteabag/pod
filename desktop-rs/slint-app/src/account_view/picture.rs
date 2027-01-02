//! A new picture for the profile: from a file, pasted, or dropped on the page.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use clarp_core::media::{self, NoPicture};
use clarp_core::org_client::{Act, OrgFailure, OrgKey};
use slint::ComponentHandle;

use super::{PAGE, fill, is_open, turn};
use crate::platform::clipboard::{self, Contents, Request};
use crate::{AccountBridge, App, AppWindow, control, people_view, view};

/// A larger file is no photo, and is not read to find out.
const MOST: u64 = 256 << 20;

thread_local! {
    /// The profiles that a picture is being cut for, also while another one
    /// is on the page.
    static MAKING: RefCell<HashSet<OrgKey>> = RefCell::default();
}

/// Whether a picture for the profile of `key` is being cut to its size.
pub(super) fn is_made(key: &OrgKey) -> bool {
    MAKING.with_borrow(|making| making.contains(key))
}

/// The profile that is on the page, which a picture is for from the moment
/// that the person asks for one. None while the page is closed.
pub(crate) fn whose(app: &App) -> Option<OrgKey> {
    PAGE.with_borrow(|page| page.key.clone().filter(|_| is_open(app)))
}

/// The same, where whoever acts now may change it for the person.
fn may_change() -> Option<OrgKey> {
    let app = crate::app()?;
    whose(&app).filter(|key| control::may(&app, key, Act::Decide))
}

/// Somebody at this window picks the file, whoever asked for that.
pub(super) fn choose() {
    let Some(key) = may_change() else { return };
    view::choose_picture(move |path| take(&key, move || read(&path)));
}

pub(crate) fn paste() {
    let Some(key) = may_change() else { return };
    let by = control::acting();
    clipboard::read(Request::Image, move |contents| {
        control::acting_for(by, || match contents {
            Contents::Image(bytes) => pasted(&key, bytes),
            Contents::Text(_) | Contents::Empty => refused(&key, NoPicture::Unreadable),
        });
    });
}

/// A picture that was pasted while the profile of `key` was on the page.
pub(crate) fn pasted(key: &OrgKey, bytes: Vec<u8>) {
    take(key, move || Ok(bytes));
}

/// Files dropped on the page. The first one is taken: there is one picture.
pub(crate) fn dropped(window: &AppWindow, files: Vec<PathBuf>) {
    window.global::<AccountBridge>().set_drop_here(false);
    let key = crate::app().and_then(|app| whose(&app));
    if let Some((key, path)) = key.zip(files.into_iter().next()) {
        take(&key, move || read(&path));
    }
}

/// Something is held over the page, or not any more.
pub(crate) fn hovered(window: &AppWindow, over: bool) {
    window.global::<AccountBridge>().set_drop_here(over && is_wanted(window));
}

/// One picture at a time: of two on their way the older one could stay.
fn is_wanted(window: &AppWindow) -> bool {
    let bridge = window.global::<AccountBridge>();
    bridge.get_editable() && bridge.get_upload() < 0.
}

fn read(path: &std::path::Path) -> Result<Vec<u8>, NoPicture> {
    let size = std::fs::metadata(path).map_err(|_| NoPicture::Unreadable)?.len();
    if size > MOST {
        return Err(NoPicture::TooLarge);
    }
    std::fs::read(path).map_err(|_| NoPicture::Unreadable)
}

fn refused(key: &OrgKey, why: NoPicture) {
    turn(|page| {
        if page.key.as_ref() == Some(key) {
            page.no_picture = OrgFailure::no_picture(why).sentence();
        }
    });
}

/// Cuts the picture to an upright square, off the window's thread, and sends
/// it to the organization of `key`. Nobody gets it where the person has gone
/// on to another profile before there was one.
fn take(key: &OrgKey, bytes: impl FnOnce() -> Result<Vec<u8>, NoPicture> + Send + 'static) {
    let stays = PAGE.with_borrow(|page| page.key.as_ref() == Some(key));
    if !stays || is_made(key) || !crate::window().is_some_and(|window| is_wanted(&window)) {
        return;
    }
    let (key, by) = (key.clone(), control::acting());
    MAKING.with_borrow_mut(|making| making.insert(key.clone()));
    turn(|page| {
        page.everywhere = false;
        page.no_picture.clear();
    });
    crate::platform::runtime::handle().spawn_blocking(move || {
        let made = bytes().and_then(|bytes| media::profile_picture(&bytes));
        let _ = slint::invoke_from_event_loop(move || {
            MAKING.with_borrow_mut(|making| making.remove(&key));
            match made {
                Err(why) => refused(&key, why),
                Ok((kind, picture)) => control::acting_for(by, || crate::with_window(|app, window| send(app, window, &key, kind, picture))),
            }
        });
    });
}

fn send(app: &Rc<App>, window: &AppWindow, key: &OrgKey, kind: &str, picture: Vec<u8>) {
    app.people.borrow_mut().set_picture(key, kind, picture);
    fill(app, window);
    people_view::settle(app, window);
}
