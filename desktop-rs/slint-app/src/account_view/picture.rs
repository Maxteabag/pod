//! A new picture for the profile: from a file, pasted, or dropped on the page.

use std::path::PathBuf;
use std::rc::Rc;

use clarp_core::media::{self, NoPicture};
use clarp_core::org_client::OrgFailure;
use slint::ComponentHandle;

use super::{PAGE, fill, turn};
use crate::platform::clipboard::{self, Contents, Request};
use crate::{AccountBridge, App, AppWindow, people_view, view};

/// A larger file is no photo, and is not read to find out.
const MOST: u64 = 256 << 20;

pub(super) fn choose() {
    view::choose_picture(|path| take(move || read(&path)));
}

pub(crate) fn paste() {
    clipboard::read(Request::Image, |contents| match contents {
        Contents::Image(bytes) => pasted(bytes),
        Contents::Text(_) | Contents::Empty => refused(NoPicture::Unreadable),
    });
}

/// A picture that was pasted while the page is open.
pub(crate) fn pasted(bytes: Vec<u8>) {
    take(move || Ok(bytes));
}

/// Files dropped on the page. The first one is taken: there is one picture.
pub(crate) fn dropped(window: &AppWindow, files: Vec<PathBuf>) {
    window.global::<AccountBridge>().set_drop_here(false);
    if let Some(path) = files.into_iter().next() {
        take(move || read(&path));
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

fn refused(why: NoPicture) {
    turn(|page| {
        page.preparing = false;
        page.no_picture = OrgFailure::no_picture(why).sentence();
    });
}

/// Cuts the picture to an upright square, off the window's thread, and sends
/// it to the organization whose profile was shown when it was chosen.
fn take(bytes: impl FnOnce() -> Result<Vec<u8>, NoPicture> + Send + 'static) {
    let Some(key) = PAGE.with_borrow(|page| page.key.clone().filter(|_| !page.preparing)) else { return };
    if !crate::window().is_some_and(|window| is_wanted(&window)) {
        return;
    }
    turn(|page| {
        page.preparing = true;
        page.everywhere = false;
        page.no_picture.clear();
    });
    crate::platform::runtime::handle().spawn_blocking(move || {
        let made = bytes().and_then(|bytes| media::profile_picture(&bytes));
        let _ = slint::invoke_from_event_loop(move || match made {
            Err(why) => refused(why),
            Ok((kind, picture)) => crate::with_window(|app, window| send(app, window, &key, kind, picture)),
        });
    });
}

fn send(app: &Rc<App>, window: &AppWindow, key: &clarp_core::org_client::OrgKey, kind: &str, picture: Vec<u8>) {
    PAGE.with_borrow_mut(|page| page.preparing = false);
    app.people.borrow_mut().set_picture(key, kind, picture);
    fill(app, window);
    people_view::settle(app, window);
}
