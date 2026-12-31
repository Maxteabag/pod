//! Where the window's text becomes a chat. The markup can only hold strings;
//! behind this module an agent's chat and a teammate's are different types,
//! and text that names no chat opens none.

use clarp_core::chat_key::ChatKey;
use clarp_core::panes::Content;
use slint::SharedString;

use crate::App;

impl App {
    /// The chat the window means by `text`.
    pub fn chat_named(&self, text: &str) -> Option<ChatKey> {
        self.handles.borrow().read(text)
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

    /// The active pane's chat.
    pub fn active_chat(&self) -> Option<ChatKey> {
        self.active_index().and_then(|i| self.pane_state.borrow()[i].content.chat().cloned())
    }
}
