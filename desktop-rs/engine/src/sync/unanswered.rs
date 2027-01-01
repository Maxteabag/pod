//! A reply to a connection that was replaced is dropped before it is applied
//! (`current_reply_tag`), so whatever waited for one is ended here. Otherwise
//! a button stays "under way", or a list "loading", until the app restarts.

use crate::Engine;

impl Engine {
    /// The connection is replaced, on this Host or for another: no request
    /// made on it answers any more.
    pub(crate) fn settle_unanswered(&mut self) {
        // Asked again when the row is next opened.
        self.tool_detail_requests.clear();
        self.fail_pending_uploads();
        self.settle_queue();
        self.settle_stops();
        self.settle_retries();
        self.settle_sign_ins();
        self.accounts_page = Default::default();
        self.settle_launch();
        self.settle_transits();
        self.settle_profile();
        self.settle_searches();
        self.settle_dashboards();
        self.settle_intentions();
    }

    /// Another Host: what is kept under a chat's bare name would show in the
    /// chat of the same name there.
    pub(crate) fn forget_host_chat_state(&mut self) {
        self.forget_queue();
        self.forget_stops();
        self.retries = Default::default();
        self.sign_ins = Default::default();
        self.transits = Default::default();
        self.coordination = Default::default();
        self.voice_errors_shown.clear();
        // What that Host was set to do; a message to the next one must not
        // stop its agent's turn on this one's word.
        self.send_while_working = Default::default();
        self.proactive = Default::default();
        self.forget_launches();
        self.forget_profile();
        self.forget_searches();
        self.forget_stories();
        self.forget_dashboards();
        self.forget_intentions();
    }
}

#[cfg(test)]
mod tests;
