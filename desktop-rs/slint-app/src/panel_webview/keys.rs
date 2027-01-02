//! While a page of the web has the keyboard, the app's own window hears none
//! of it. Somebody who calls is worth more than the page: the keys for that
//! work there too, and the page never gets them.

use std::cell::Cell;
use std::rc::Rc;

use gtk::gdk::ModifierType;
use gtk::glib::Propagation;
use gtk::prelude::*;
use wry::WebViewExtUnix;

/// A key that is held comes again sooner than this.
const HELD_MS: u32 = 1_000;

pub(super) fn listen(page: &wry::WebView) {
    let page = page.webview();
    // Which key is down, and when it was said last. Nothing says that it came
    // up where the page lost the keyboard meanwhile.
    let held = Rc::new(Cell::new(None));
    let down = held.clone();
    page.connect_key_press_event(move |_, event| {
        let state = event.state();
        let [control, alt, shift] = [ModifierType::CONTROL_MASK, ModifierType::MOD1_MASK, ModifierType::SHIFT_MASK].map(|key| state.contains(key));
        let Some(letter) = event.keyval().to_unicode().filter(|_| control || alt) else { return Propagation::Proceed };
        let (key, at) = (event.hardware_keycode(), event.time());
        let again = down.replace(Some((key, at))).is_some_and(|(before, since)| before == key && at.wrapping_sub(since) < HELD_MS);
        let chord = crate::keymap::chord(&letter.to_string(), control, alt, shift);
        if chord.is_some_and(|chord| crate::commands::key_in_a_page(&chord, again)) { Propagation::Stop } else { Propagation::Proceed }
    });
    page.connect_key_release_event(move |_, _| {
        held.set(None);
        Propagation::Proceed
    });
}
