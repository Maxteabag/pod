//! A chat in Conversation view that has little to draw reads further back.

use clarp_core::panes::Content;

use super::PaneState;
use crate::App;

/// Rows that fill a screen.
const ROWS: usize = 12;
/// Pages that are read whole for them, and then as many of the conversation.
const PAGES: u32 = 5;

impl App {
    /// A Conversation page shorter than the screen must not look empty:
    /// older pages are read, as scrolling up reads them, until there are
    /// enough rows or history ends. Where a page has nothing to draw, or five
    /// were not enough, only the conversation is read on: agents may have
    /// written hundreds of rows to each other since. A new round begins when
    /// the chat opens or switches to Conversation, and after one that ended:
    /// a chat that is read anew from its end may need the next.
    pub(super) fn fill_conversation(&self, pane: &mut PaneState, conversation: bool) {
        if !conversation {
            pane.fill = (Content::Empty, 0);
            return;
        }
        let mut engine = self.engine.borrow_mut();
        let more = engine.conversation(&pane.session).is_some_and(|c| c.has_more());
        let filled = pane.shown.len() >= ROWS || !more;
        if filled || pane.fill.0 != pane.content {
            pane.fill = (pane.content.clone(), 0);
        }
        // One read at a time, and a chat opened from its saved copy reads what
        // is new first. The end of each is told here, whatever it brought.
        if filled || engine.log_pending(&pane.session) || pane.fill.1 >= 2 * PAGES {
            return;
        }
        let alone = pane.shown.is_empty() || pane.fill.1 >= PAGES;
        // A jump may look for a message that the conversation leaves out.
        if alone && crate::search_view::seeking_message(&pane.session) {
            return;
        }
        pane.fill.1 += 1;
        if alone {
            engine.load_older_conversation(&pane.session);
        } else {
            engine.load_older(&pane.session);
        }
    }
}
