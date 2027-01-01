//! Where the window's text becomes a chat. The markup can only hold strings;
//! behind this module an agent's chat and a teammate's are different types,
//! and text that names no chat opens none.

use std::path::PathBuf;
use std::rc::Rc;

use clarp_core::chat_key::ChatKey;
use clarp_core::panes::Content;
use slint::SharedString;

use crate::platform::clipboard;
use crate::{App, AppWindow, people_view};

impl App {
    /// The chat the window means by `text`.
    pub fn chat_named(&self, text: &str) -> Option<ChatKey> {
        self.handles.borrow().read(text)
    }

    /// The teammate whose chat the window means by `text`.
    pub(crate) fn teammate(&self, text: &str) -> Option<ChatKey> {
        self.chat_named(text).filter(ChatKey::is_teammate)
    }

    /// What the window calls `content`.
    pub(super) fn text_of(&self, content: &Content) -> SharedString {
        self.handles.borrow_mut().content(content).into()
    }

    /// Reads ahead an agent's chat that may be opened next.
    pub fn prefetch(&self, text: &str) {
        if let Some(ChatKey::Agent(session)) = self.chat_named(text) {
            self.engine.borrow_mut().prefetch_chat(&session);
        }
    }

    /// What pane `id` shows; None when there is no such pane.
    pub fn content_of(&self, id: &str) -> Option<Content> {
        self.pane_state.borrow().iter().find(|p| p.id == id).map(|p| p.content.clone())
    }

    /// The chat pane `id` shows.
    pub fn chat_of(&self, id: &str) -> Option<ChatKey> {
        self.content_of(id).and_then(|content| content.chat().cloned())
    }

    /// The teammate whose chat is active, also while something that was opened
    /// from it is in front.
    pub(crate) fn active_teammate(&self) -> Option<ChatKey> {
        self.engine.borrow().active_teammate().cloned()
    }

    /// What the window calls the chat in the active pane: an agent's session,
    /// or the name a teammate's chat has in this run. Empty without one.
    pub(crate) fn active_name(&self) -> String {
        let teammate = self.active_chat().filter(ChatKey::is_teammate);
        teammate.map_or_else(|| self.active_session().to_string(), |chat| self.name_for(&chat))
    }

    /// The same of pane `id`. None when there is no such pane.
    pub(crate) fn pane_name(&self, id: &str) -> Option<String> {
        match self.chat_of(id).filter(ChatKey::is_teammate) {
            Some(chat) => Some(self.name_for(&chat)),
            None => self.pane_session(id).map(|session| session.to_string()),
        }
    }

    /// These files go with the draft in `chat`.
    pub(crate) fn attach_files(self: &Rc<Self>, window: &AppWindow, chat: &ChatKey, files: Vec<PathBuf>) {
        match chat {
            ChatKey::Teammate { .. } => people_view::attach(self, window, chat, files),
            ChatKey::Agent(session) => {
                for path in files {
                    self.engine.borrow_mut().attach_file(session, &path);
                }
                crate::pump_now(self);
            }
        }
    }

    /// A picture from the clipboard goes with the draft in `chat`.
    pub(crate) fn attach_picture(self: &Rc<Self>, window: &AppWindow, chat: Option<&ChatKey>, png: Vec<u8>) {
        if let Some(chat) = chat.filter(|chat| chat.is_teammate()) {
            return people_view::attach_picture(self, window, chat, png);
        }
        let session = chat.map(ChatKey::session).unwrap_or_default();
        clipboard::attach_image(&mut self.engine.borrow_mut(), &session, png);
        crate::pump_now(self);
    }

    /// The active pane's chat.
    pub fn active_chat(&self) -> Option<ChatKey> {
        self.active_index().and_then(|i| self.pane_state.borrow()[i].content.chat().cloned())
    }
}
