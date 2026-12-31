//! Files dropped on the window. They go to what is in front: the picture of
//! the Account page, or the draft in the open chat.

use std::cell::RefCell;
use std::path::PathBuf;

use slint::winit_030::winit::event::WindowEvent;

use super::later;
use crate::account_view;

thread_local! {
    /// There is an event for each file of a drop. They are taken together.
    static DROPPED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn observe(event: &WindowEvent) {
    match event {
        WindowEvent::HoveredFile(_) => later(|| hover(true)),
        WindowEvent::HoveredFileCancelled => later(|| hover(false)),
        WindowEvent::DroppedFile(path) => {
            let first = DROPPED.with_borrow_mut(|files| {
                files.push(path.clone());
                files.len() == 1
            });
            if first {
                later(take);
            }
        }
        _ => {}
    }
}

fn hover(over: bool) {
    crate::with_window(|app, window| {
        if account_view::is_open(app) {
            account_view::hovered(window, over);
        }
    });
}

fn take() {
    dropped(DROPPED.take());
}

/// Takes in the files of one drop.
pub(crate) fn dropped(files: Vec<PathBuf>) {
    crate::with_window(|app, window| {
        if account_view::is_open(app) {
            return account_view::dropped(window, files);
        }
        // Whatever lies over the chats has no place for a file.
        if !crate::app::events::chats_in_front(app, window) {
            return;
        }
        if let Some(chat) = crate::control::composer_chat(app) {
            app.attach_files(window, &chat, files);
        }
    });
}
