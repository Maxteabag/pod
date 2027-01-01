//! Where the keyboard is, which picks the keyboard map's state, and how it
//! comes back when nothing shown has it.

use i_slint_core::{item_tree::ParentItemTraversalMode, items::TextInput, window::WindowInner};
use slint::ComponentHandle;

use super::switcher_ops::surface_takes_keyboard;
use crate::{App, AppWindow};

/// Where the text of what is on the side panel stands, as it was written.
pub(super) const PANEL_TEXT: &str = "block-view-code";

/// The text field that has the keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TextFocus {
    #[default]
    None,
    /// Text that can be selected but not changed: a message in the chat.
    Reading,
    /// A field that letters type into.
    Writing,
}

fn text_focus(window: &AppWindow) -> TextFocus {
    if !window.get_text_input_focused() {
        return TextFocus::None;
    }
    let item = WindowInner::from_pub(window.window())
        .focus_item
        .borrow()
        .upgrade();
    let reading = item
        .and_then(|item| item.downcast::<TextInput>())
        .is_some_and(|input| input.as_pin_ref().read_only());
    if reading {
        TextFocus::Reading
    } else {
        TextFocus::Writing
    }
}

/// A card's answer field has the keyboard. The field says so itself, but one
/// removed with the keyboard still in it never takes that back: only while
/// some field is being written in does its word count.
pub(super) fn writing_in_card(app: &App, window: &AppWindow) -> bool {
    window.global::<crate::ArtifactBridge>().get_editing()
        && !app.active_report().composer_focused
        && text_focus(window) == TextFocus::Writing
}

/// The text of an artifact is being written in on the side panel.
pub(super) fn writing_on_the_panel(window: &AppWindow) -> bool {
    window.global::<crate::ArtifactPanelBridge>().get_editing() && is_on(window, PANEL_TEXT)
}

/// Whether the control with this ID has the keyboard.
pub(super) fn is_on(window: &AppWindow, id: &str) -> bool {
    use i_slint_core::accessibility::AccessibleStringProperty;
    let item = WindowInner::from_pub(window.window())
        .focus_item
        .borrow()
        .upgrade();
    item.and_then(|item| item.accessible_string_property(AccessibleStringProperty::Id))
        .as_deref()
        == Some(id)
}

/// What the keyboard is on among the chats.
#[derive(Clone, Copy, Debug, Default)]
struct ChatsKeyboard {
    search: bool,
    find: bool,
    /// The composer's own report, a frame behind.
    composer: bool,
    /// Known the moment a field takes the keyboard: keys typed straight after
    /// a click on the composer go to the draft.
    text: TextFocus,
    sidebar: bool,
}

impl ChatsKeyboard {
    fn now(app: &App, window: &AppWindow) -> Self {
        let chats = window.get_surface() == "chats";
        Self {
            search: window.get_search_focused(),
            find: chats && crate::find_view::focused(window),
            composer: app.active_report().composer_focused,
            text: if chats {
                text_focus(window)
            } else {
                TextFocus::None
            },
            sidebar: window.get_sidebar_focused(),
        }
    }

    /// The same with an artifact on the side panel. What is written there is
    /// text too, and no letter of it means anything to the chat. `chat`:
    /// whether the chat's keys work where no text is written.
    fn beside_a_panel(self, chat: bool) -> &'static str {
        match self.state() {
            "pane" if !chat => "modal",
            state => state,
        }
    }

    const fn state(self) -> &'static str {
        if self.search {
            "search"
        } else if self.find {
            // The find bar's field: its own keys, then the composer's.
            "find"
        } else if self.composer || (matches!(self.text, TextFocus::Writing) && !self.sidebar) {
            // A card's answer field types like the composer, and so does the
            // text of an artifact.
            "composer"
        } else if self.sidebar {
            "sidebar"
        } else {
            // Clicked message text is still the chat: nothing types into it,
            // so I and the other letters keep their meaning.
            "pane"
        }
    }
}

/// The keyboard map's state for where the keyboard is now.
pub fn context(app: &App, window: &AppWindow) -> &'static str {
    // Link hints take every key while they show.
    if crate::link_hints::active() {
        return "hints";
    }
    // The key bindings editor takes every key (it says which in the bar).
    if !app.switcher.borrow().open && *app.overlay.borrow() == "keymap" {
        return "keymap";
    }
    // The font picker takes its keys; letters type into its search.
    if !app.switcher.borrow().open && *app.overlay.borrow() == crate::font_view::OVERLAY {
        return "fonts";
    }
    // The processes panel moves, opens and stops with its own keys.
    if !app.switcher.borrow().open && *app.overlay.borrow() == crate::processes_view::OVERLAY {
        return "processes";
    }
    // An agent's publications move, filter and open with their own keys.
    if !app.switcher.borrow().open && *app.overlay.borrow() == crate::publications_view::OVERLAY {
        return "publications";
    }
    // The Story viewer handles Left/Right/Space/Esc directly.
    if !app.switcher.borrow().open && *app.overlay.borrow() == crate::stories_view::OVERLAY {
        return "stories";
    }
    if app.switcher.borrow().open || !app.overlay.borrow().is_empty() {
        // ---- launch dialogs: the hub has its own keyboard state.
        if !app.switcher.borrow().open && *app.overlay.borrow() == crate::launch_view::HUB {
            return "launch";
        }
        if !app.switcher.borrow().open && crate::profile_view::transit_open(app, window) {
            return "transit";
        }
        // The agent profile: its rows, sections and layers by key.
        if !app.switcher.borrow().open && crate::profile_view::keyboard(app, window) {
            return "profile";
        }
        // Docked right-hand Artifacts side panel keeps the chat live and interactive:
        // when the user clicks into the composer, sidebar, or search while docked,
        // those regions keep their own keyboard context.
        let docked_panel = !app.switcher.borrow().open
            && matches!(
                app.overlay.borrow().as_str(),
                "report" | crate::block_view::OVERLAY
            )
            && crate::artifact_panel::is_open(window)
            && !crate::artifact_panel::is_fullscreen(window);
        if docked_panel {
            if writing_in_card(app, window) {
                return "composer";
            }
            // When the artifact view is mounted as a first-class workspace pane,
            // it participates in normal pane navigation & movement shortcuts.
            // Beside one that is not, the chat's keys work while the chat has
            // the keyboard.
            let in_chat = !window.get_artifact_panel_focused()
                && (app.active_report().transcript_focused
                    || text_focus(window) == TextFocus::Reading);
            let chat = window.get_surface() == "chats"
                && (in_chat || app.engine.borrow().panes().find_artifact_pane().is_some());
            return ChatsKeyboard::now(app, window).beside_a_panel(chat);
        }
        return "modal";
    }
    match window.get_surface().as_str() {
        "updates" => return "updates",
        "artifacts" if window.get_artifacts_library_search_focused() => return "artifacts-search",
        "artifacts" => return "artifacts",
        "goals" | "janitors" | "terminal" | "explorer" | "processes" => return "hub",
        "intentions" if window.get_intentions_search_focused() => return "intentions-search",
        "intentions" => return "intentions",
        "dashboards" => return "dashboards",
        "organization" => return "organization",
        // Beside the explorer, which keeps its own keys.
        "calls" | "oracle" | "meetings" if !window.get_search_focused() && !window.get_sidebar_focused() => return "calls",
        "settings" if window.get_settings_search_focused() => return "settings-search",
        "settings" => return "settings",
        _ => {}
    }
    ChatsKeyboard::now(app, window).state()
}

/// The region that has the keyboard now, or the one that last had it (a
/// dialog gives the keyboard back to it).
pub fn keyboard_region(app: &App, window: &AppWindow) -> &'static str {
    region(app, window).unwrap_or_else(|| LAST_REGION.with(std::cell::Cell::get))
}

/// The region that has the keyboard, if one does (none while the window
/// is behind another).
fn region(app: &App, window: &AppWindow) -> Option<&'static str> {
    let report = app.active_report();
    if window.get_search_focused() {
        Some("search")
    } else if report.composer_focused {
        Some("composer")
    } else if window.get_sidebar_focused() {
        Some("sidebar")
    } else if report.transcript_focused || reading_the_chat(app, window) {
        Some("pane")
    } else {
        None
    }
}

/// Clicked message text has the keyboard.
fn reading_the_chat(app: &App, window: &AppWindow) -> bool {
    window.get_surface() == "chats"
        && text_focus(window) == TextFocus::Reading
        && !app.engine.borrow().panes().active_is_artifact()
}

thread_local! {
    /// The region that last had the keyboard.
    static LAST_REGION: std::cell::Cell<&'static str> = const { std::cell::Cell::new("composer") };
}

/// Keeps the region that has the keyboard, to give it back there.
pub(super) fn remember_region(app: &App, window: &AppWindow) {
    if let Some(region) = region(app, window) {
        LAST_REGION.with(|r| r.set(region));
    }
}

/// True when the currently focused Slint item is alive and visible along its
/// entire parent chain (catches focus trapped inside hidden surfaces/panes).
pub(super) fn has_live_visible_focus(window: &AppWindow) -> bool {
    let inner = WindowInner::from_pub(window.window());
    let Some(mut item) = inner.focus_item.borrow().upgrade() else {
        return false;
    };
    loop {
        if !item.is_visible() {
            return false;
        }
        match item.parent_item(ParentItemTraversalMode::StopAtPopups) {
            Some(parent) => item = parent,
            None => return true,
        }
    }
}

/// Something lies over the page. The artifact panel beside it does not.
pub fn has_a_dialog(app: &App, window: &AppWindow) -> bool {
    let overlay = app.overlay.borrow();
    !overlay.is_empty()
        && !(matches!(overlay.as_str(), "report" | crate::block_view::OVERLAY)
            && crate::artifact_panel::is_open(window)
            && !crate::artifact_panel::is_fullscreen(window))
}

/// The window is in front again (or a key arrived) and nothing in it has
/// the keyboard: the region that last had it gets it back.
pub fn regain_keyboard(app: &App, window: &AppWindow) {
    // A blocking modal dialog keeps its own focus; non-blocking docked/pane
    // artifact views still recover focus if it was dropped across window switches.
    if has_a_dialog(app, window) {
        let overlay = app.overlay.borrow().clone();
        // What the keyboard was on goes with what it was for: an organization
        // that was left, a device that was let in.
        if matches!(overlay.as_str(), crate::account_view::OVERLAY | crate::people_view::person::OVERLAY | crate::share_view::OVERLAY)
            && !has_live_visible_focus(window)
        {
            window.invoke_focus_dialog();
        }
        return;
    }
    // What has the keyboard must be shown along its full parent chain: a key
    // for something hidden (the chats' composer behind Updates, or an inactive
    // workspace pane) goes nowhere, not even to the window's own keys (#846).
    if has_live_visible_focus(window) {
        return;
    }
    if app.switcher.borrow().open {
        eprintln!(
            "clarp-slint: keyboard: nothing shown had the keyboard; giving it back to the switcher"
        );
        window.invoke_focus_switcher();
        return;
    }
    if surface_takes_keyboard(window) {
        eprintln!(
            "clarp-slint: keyboard: nothing shown had the keyboard; giving it back to {}",
            window.get_surface()
        );
        return;
    }
    if app.engine.borrow().panes().active_is_artifact() && crate::artifact_panel::is_open(window) {
        eprintln!(
            "clarp-slint: keyboard: nothing shown had the keyboard; giving it back to the artifact pane"
        );
        window.invoke_focus_artifact_panel();
        return;
    }
    if window.get_zen_active() {
        app.focus_transcript();
        return;
    }
    let region = LAST_REGION.with(std::cell::Cell::get);
    eprintln!("clarp-slint: keyboard: nothing had the keyboard; giving it back to the {region}");
    match region {
        "search" => window.invoke_focus_search(),
        "sidebar" => window.invoke_focus_sidebar(),
        "pane" => app.focus_transcript(),
        _ => app.focus_composer(),
    }
}

#[cfg(test)]
mod tests {
    use super::{ChatsKeyboard, TextFocus};
    use crate::keymap::{Facts, Overrides, action_for};

    /// What I does with the keyboard there, in an agent's chat.
    fn insert(at: ChatsKeyboard) -> Option<&'static str> {
        let facts = Facts {
            agent: true,
            ..Facts::default()
        };
        let state = if at.state() == "find" {
            "composer"
        } else {
            at.state()
        };
        action_for(state, "I", &Overrides::new(), facts)
    }

    #[test]
    fn i_reaches_the_composer_from_the_chat_its_text_and_the_explorer() {
        let chat = ChatsKeyboard::default();
        assert_eq!(chat.state(), "pane");
        assert_eq!(insert(chat), Some("focus-composer"));

        let message = ChatsKeyboard {
            text: TextFocus::Reading,
            ..chat
        };
        assert_eq!(
            message.state(),
            "pane",
            "clicked message text is the chat, not the composer"
        );
        assert_eq!(insert(message), Some("focus-composer"));

        let explorer = ChatsKeyboard {
            sidebar: true,
            ..chat
        };
        assert_eq!(explorer.state(), "sidebar");
        assert_eq!(insert(explorer), Some("focus-composer"));
    }

    /// An artifact on the side panel takes no key from the chat beside it,
    /// and the chat takes no letter from what is written there.
    #[test]
    fn a_text_on_the_side_panel_is_written_in_like_any_other() {
        let chat = ChatsKeyboard::default();
        assert_eq!(chat.beside_a_panel(true), "pane");
        assert_eq!(chat.beside_a_panel(false), "modal", "the chat's keys rest");
        let writing = ChatsKeyboard {
            text: TextFocus::Writing,
            ..chat
        };
        let finding = ChatsKeyboard {
            find: true,
            ..writing
        };
        for chat in [true, false] {
            assert_eq!(writing.beside_a_panel(chat), "composer");
            assert_eq!(finding.beside_a_panel(chat), "find");
        }
        let facts = Facts {
            agent: true,
            artifacts: true,
            artifact: true,
            attention: true,
            ..Facts::default()
        };
        for letter in ["I", "J", "K", "O", "B", "S", "U", "N", "E", "H", "F", "V", "W", "C", "?", "1", "Space", "Return", "Tab", "Delete", "Left", "Ctrl+W"] {
            let action = action_for(writing.beside_a_panel(true), letter, &Overrides::new(), facts);
            assert_eq!(action, None, "{letter} is written");
        }
    }

    #[test]
    fn i_is_a_letter_in_every_field() {
        for (field, state) in [
            (
                ChatsKeyboard {
                    composer: true,
                    ..ChatsKeyboard::default()
                },
                "composer",
            ),
            // Before the composer's own report arrives, and in a card's field.
            (
                ChatsKeyboard {
                    text: TextFocus::Writing,
                    ..ChatsKeyboard::default()
                },
                "composer",
            ),
            (
                ChatsKeyboard {
                    find: true,
                    text: TextFocus::Writing,
                    ..ChatsKeyboard::default()
                },
                "find",
            ),
            (
                ChatsKeyboard {
                    search: true,
                    text: TextFocus::Writing,
                    ..ChatsKeyboard::default()
                },
                "search",
            ),
        ] {
            assert_eq!(field.state(), state);
            assert_eq!(insert(field), None, "I types in {state}");
        }
    }
}
