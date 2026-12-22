//! Pure visibility rules for the chat composer's auto-hide mode.
//!
//! Mirrors the Slint `composer-box.auto-hidden` binding in `pane.slint`:
//! when enabled, the composer collapses out of the way only when unfocused and
//! completely clear of unsent drafts, attachments, voice recording,
//! transcription, open popups, mentions, or an in-flight send animation.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ComposerAutoHideState {
    pub auto_hide_enabled: bool,
    pub available: bool,
    pub instant_canvas: bool,
    pub editor_focused: bool,
    pub has_draft: bool,
    pub has_attachments: bool,
    pub recording: bool,
    pub transcribing: bool,
    pub popup_active: bool,
    pub mentions_open: bool,
    pub send_animating: bool,
}

impl ComposerAutoHideState {
    /// True when the composer should collapse to zero height and yield its
    /// vertical space to the transcript.
    pub const fn is_auto_hidden(&self) -> bool {
        self.auto_hide_enabled
            && self.available
            && !self.instant_canvas
            && !self.editor_focused
            && !self.has_draft
            && !self.has_attachments
            && !self.recording
            && !self.transcribing
            && !self.popup_active
            && !self.mentions_open
            && !self.send_animating
    }

    /// True when the thin bottom-edge reveal affordance should be shown.
    pub const fn show_reveal_strip(&self) -> bool {
        self.available && self.is_auto_hidden()
    }
}

#[cfg(test)]
mod tests {
    use super::ComposerAutoHideState;
    use crate::settings_layout::{
        SettingPlacement, SettingScope, placement_for, scope_for, section_in_scope_category,
    };

    fn idle_enabled() -> ComposerAutoHideState {
        ComposerAutoHideState {
            auto_hide_enabled: true,
            available: true,
            ..Default::default()
        }
    }

    #[test]
    fn hidden_when_enabled_unfocused_and_empty() {
        let state = idle_enabled();
        assert!(state.is_auto_hidden());
        assert!(state.show_reveal_strip());
    }

    #[test]
    fn disabled_setting_never_hides() {
        let state = ComposerAutoHideState {
            auto_hide_enabled: false,
            available: true,
            ..Default::default()
        };
        assert!(!state.is_auto_hidden());
        assert!(!state.show_reveal_strip());
    }

    #[test]
    fn stays_visible_when_focused_or_active_content_present() {
        let mut s = idle_enabled();
        s.editor_focused = true;
        assert!(!s.is_auto_hidden());
        assert!(!s.show_reveal_strip());

        let mut s = idle_enabled();
        s.has_draft = true;
        assert!(!s.is_auto_hidden(), "unsent draft keeps composer visible");

        let mut s = idle_enabled();
        s.has_attachments = true;
        assert!(!s.is_auto_hidden(), "attached files keep composer visible");

        let mut s = idle_enabled();
        s.recording = true;
        assert!(!s.is_auto_hidden(), "active voice recording keeps composer visible");

        let mut s = idle_enabled();
        s.transcribing = true;
        assert!(!s.is_auto_hidden(), "active transcription keeps composer visible");

        let mut s = idle_enabled();
        s.popup_active = true;
        assert!(!s.is_auto_hidden(), "open composer popup keeps composer visible");

        let mut s = idle_enabled();
        s.mentions_open = true;
        assert!(!s.is_auto_hidden(), "open mention list keeps composer visible");

        let mut s = idle_enabled();
        s.instant_canvas = true;
        assert!(!s.is_auto_hidden(), "instant new chat canvas keeps composer visible");
    }

    #[test]
    fn settings_layout_places_autohidecomposer_under_client_chats_primary() {
        assert_eq!(scope_for("autohidecomposer", "CHATS"), SettingScope::Client);
        assert_eq!(placement_for("autohidecomposer", "CHATS"), SettingPlacement::Primary);
        assert!(section_in_scope_category(SettingScope::Client, "CHATS", "chats"));
    }
}
