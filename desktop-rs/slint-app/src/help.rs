//! `?`: the keys that matter where the keyboard is (the chat, a card, the
//! explorer, a surface), a dozen or so in a few groups, spelled as the user
//! bound them, with the user's own bindings (double presses too) and a line
//! on where to find the rest.

use std::collections::HashMap;

use clarp_core::tr;

use crate::keymap::{self, Overrides};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub keys: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub title: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Help {
    pub title: String,
    pub groups: Vec<Group>,
    pub footer: String,
}

/// How many of the user's own bindings the help lists.
const YOURS: usize = 5;

fn display_keys(keys: &[String]) -> String {
    keys.iter().map(|key| keymap::display(key)).collect::<Vec<_>>().join(" / ")
}

struct Builder<'a> {
    bindings: &'a [keymap::Binding],
    shown: HashMap<&'static str, &'a [String]>,
    groups: Vec<Group>,
}

impl<'a> Builder<'a> {
    fn keys(&self, action: &str) -> &'a [String] {
        self.bindings.iter().find(|entry| entry.action == action).map_or(&[], |entry| entry.keys.as_slice())
    }

    fn show_keys(&mut self, action: &'static str) -> Option<String> {
        let keys = self.keys(action);
        if keys.is_empty() || self.shown.contains_key(action) {
            return None;
        }
        let visible = &keys[..keys.len().min(2)];
        self.shown.insert(action, visible);
        Some(display_keys(visible))
    }

    fn group(&mut self, title: String) {
        self.groups.push(Group { title, items: Vec::new() });
    }
    /// A control's fixed key.
    fn fixed(&mut self, keys: &str, label: &str) {
        if let Some(group) = self.groups.last_mut() {
            group.items.push(Item { keys: keys.to_owned(), label: label.to_owned() });
        }
    }
    /// An action of the keyboard map, as bound; left out when it has no key.
    fn action(&mut self, action: &'static str, label: &str) {
        if let Some(keys) = self.show_keys(action) {
            self.fixed(&keys, label);
        }
    }
}

/// The help for the map's `state`; `on_card` when the keyboard is on an
/// artifact card in the chat.
pub fn help(state: &str, on_card: bool, overrides: &Overrides) -> Help {
    let bindings = keymap::help_bindings(state, overrides);
    let mut b = Builder { bindings: &bindings, shown: HashMap::new(), groups: Vec::new() };
    let title = match (state, on_card) {
        // i18n: Keys help (?), title while the keyboard is on an artifact card in the chat
        ("pane", true) => tr!("Keys on a card"),
        // i18n: Keys help (?), title while the keyboard is on the chat
        ("pane", false) => tr!("Keys in the chat"),
        // i18n: Keys help (?), title while the keyboard is on the explorer (the list of chats)
        ("sidebar", _) => tr!("Keys in the explorer"),
        // i18n: Keys help (?), title elsewhere; {} is the key context's name (e.g. Settings, Updates)
        (other, _) => tr!("Keys in {}", keymap::context_name(other)),
    };
    match (state, on_card) {
        ("pane", true) => {
            // i18n: Keys help (?), on a card in the chat: a group heading: keys for the artifact card the keyboard is on (noun)
            b.group(tr!("help group" => "Card"));
            // i18n: Keys help (?), on a card in the chat: what a key does, beside the keys of `artifact-next`
            b.action("artifact-next", &tr!("Next card"));
            // i18n: Keys help (?), on a card in the chat: what a key does, beside the keys of `artifact-previous`
            b.action("artifact-previous", &tr!("Previous card"));
            // i18n: Keys help (?), on a card in the chat: what a key does (verb), beside the keys of `artifact-open`
            b.action("artifact-open", &tr!("verb" => "Open"));
            // i18n: Keys help, selected audio or video card
            b.action("artifact-expand", &tr!("Open in floating player"));
            // i18n: Keys help (?), on a card in the chat: what a key does, beside the key "1-9"
            b.fixed("1-9", &tr!("Choose an answer"));
            // i18n: Keys help (?), on a card in the chat: what a key does (verb), beside the keys of `artifact-discard`
            b.action("artifact-discard", &tr!("verb" => "Discard"));
            // i18n: Keys help (?), on a card in the chat: what a key does, beside the key "Left / Right"
            b.fixed("Left / Right", &tr!("Step or seek"));
            // i18n: Keys help (?), on a card in the chat: what a key does, beside the keys of `artifact-stop`
            b.action("artifact-stop", &tr!("Stop a clip"));
            // i18n: Keys help (?), on a card in the chat: what a key does, beside the key "Esc"
            b.fixed("Esc", &tr!("Leave the cards"));
            // i18n: Keys help (?), on a card in the chat: a group heading: keys that move the keyboard somewhere else (verb, as in "go to")
            b.group(tr!("help group" => "Go"));
            // i18n: Keys help (?), on a card in the chat: what a key does, beside the key I
            b.fixed("I", &tr!("Insert (type)"));
            // i18n: Keys help (?), on a card in the chat: what a key does, beside the keys of `link-hints`
            b.action("link-hints", &tr!("Open a link"));
        }
        ("pane", false) => {
            // i18n: Keys help (?), in the chat: a group heading: keys that move or scroll within the chat or the list (verb)
            b.group(tr!("help group" => "Move"));
            // i18n: Keys help (?), in the chat: what a key does (verb), beside the key "Up / Down"
            b.fixed("Up / Down", &tr!("verb" => "Scroll"));
            // i18n: Keys help (?), in the chat: what a key does, beside the key "PgUp / PgDn"
            b.fixed("PgUp / PgDn", &tr!("A page"));
            // i18n: Keys help (?), in the chat: what a key does, beside the key "Home / End"
            b.fixed("Home / End", &tr!("Top / latest"));
            // i18n: Keys help (?), in the chat: a group heading: keys that do something (verb)
            b.group(tr!("help group" => "Act"));
            // i18n: Keys help (?), in the chat: what a key does, beside the keys of `link-hints`
            b.action("link-hints", &tr!("Open a link"));
            // i18n: Keys help (?), in the chat: what a key does (noun), beside the keys of `artifact-previous`
            b.action("artifact-previous", &tr!("Cards"));
            // i18n: Keys help (?), in the chat: what a key does, beside the keys of `stop-agent`
            b.action("stop-agent", &tr!("Stop the agent"));
            // i18n: Keys help (?), in the chat: what a key does, beside the keys of `agent-processes`
            b.action("agent-processes", &tr!("Jobs and helpers"));
            // i18n: Keys help (?), in the chat: what a key does (noun), beside the keys of `switcher`
            b.action("switcher", &tr!("Commands"));
            // i18n: Keys help (?), in the chat: a group heading: keys that move the keyboard somewhere else (verb, as in "go to")
            b.group(tr!("help group" => "Go"));
            // i18n: Keys help (?), in the chat: what a key does, beside the keys of `focus-composer`
            b.action("focus-composer", &tr!("Insert (type)"));
            // i18n: Keys help (?), in the chat: what a key does (noun), beside the keys of `focus-sidebar`
            b.action("focus-sidebar", &tr!("Explorer"));
            // i18n: Keys help (?), in the chat: what a key does, beside the keys of `next-attention`
            b.action("next-attention", &tr!("Next attention"));
            // i18n: Keys help (?), in the chat: what a key does, beside the keys of `split-right`
            b.action("split-right", &tr!("Split right"));
            // i18n: Keys help (?), in the chat: what a key does, beside the keys of `close-pane`
            b.action("close-pane", &tr!("Close pane"));
            // i18n: Keys help (?), in the chat: what a key does, beside the keys of `new-workspace`
            b.action("new-workspace", &tr!("New tab"));
            // i18n: Keys help (?), in the chat: what a key does, beside the keys of `next-workspace`
            b.action("next-workspace", &tr!("Next tab"));
        }
        ("sidebar", _) => {
            // i18n: Keys help (?), in the explorer: a group heading: keys that move or scroll within the chat or the list (verb)
            b.group(tr!("help group" => "Move"));
            // i18n: Keys help (?), in the explorer: what a key does, beside the keys of `agent-next`
            b.action("agent-next", &tr!("Next chat"));
            // i18n: Keys help (?), in the explorer: what a key does, beside the keys of `agent-previous`
            b.action("agent-previous", &tr!("Previous chat"));
            // i18n: Keys help (?), in the explorer: a group heading: keys that do something (verb)
            b.group(tr!("help group" => "Act"));
            // i18n: Keys help (?), in the explorer: what a key does (verb), beside the keys of `agent-open`
            b.action("agent-open", &tr!("verb" => "Open"));
            // i18n: Keys help (?), in the explorer: what a key does (verb), beside the keys of `agent-search`
            b.action("agent-search", &tr!("verb" => "Filter"));
            // i18n: Keys help (?), in the explorer: what a key does (noun), beside the keys of `toggle-preview`
            b.action("toggle-preview", &tr!("Live preview"));
            // i18n: Keys help (?), in the explorer: what a key does (verb), beside the keys of `unfold`
            b.action("unfold", &tr!("verb" => "Unfold"));
            // i18n: Keys help (?), in the explorer: what a key does (verb), beside the keys of `fold`
            b.action("fold", &tr!("verb" => "Fold"));
            // i18n: Keys help (?), in the explorer: what a key does, beside the keys of `agent-processes`
            b.action("agent-processes", &tr!("Jobs and helpers"));
            // i18n: Keys help (?), in the explorer: what a key does, beside the keys of `new`
            b.action("new", &tr!("New agent"));
            // i18n: Keys help (?), in the explorer: a group heading: keys that move the keyboard somewhere else (verb, as in "go to")
            b.group(tr!("help group" => "Go"));
            // i18n: Keys help (?), in the explorer: what a key does (noun), beside the keys of `focus-pane`
            b.action("focus-pane", &tr!("Chat"));
            // i18n: Keys help (?), in the explorer: what a key does, beside the keys of `focus-composer`
            b.action("focus-composer", &tr!("Insert (type)"));
            // i18n: Keys help (?), in the explorer: what a key does, beside the keys of `sidebar`
            b.action("sidebar", &tr!("Hide the explorer"));
            // i18n: Keys help (?), in the explorer: what a key does (noun), beside the keys of `switcher`
            b.action("switcher", &tr!("Commands"));
        }
        _ => {
            // i18n: Keys help (?), elsewhere: a group heading: keys that work in the place the keyboard is (adverb)
            b.group(tr!("help group" => "Here"));
            for binding in bindings.iter().filter(|x| x.hint && x.action != "help-keys").take(10) {
                let label = keymap::editor_label(binding.action);
                b.action(binding.action, label.as_deref().unwrap_or(&binding.label));
            }
            // i18n: Keys help (?), elsewhere: a group heading: keys that move the keyboard somewhere else (verb, as in "go to")
            b.group(tr!("help group" => "Go"));
            // i18n: Keys help (?), elsewhere: what a key does (noun), beside the keys of `chats`
            b.action("chats", &tr!("Chats"));
            // i18n: Keys help (?), elsewhere: what a key does (noun), beside the keys of `switcher`
            b.action("switcher", &tr!("Commands"));
        }
    }
    if matches!(state, "pane" | "composer" | "sidebar" | "search") {
        // i18n: Keys help (?), shortcut to show only the active chat transcript
        b.action("toggle-zen-reading", &tr!("Zen reading mode"));
    }
    let mut footer = Vec::new();
    if let Some(editor) = b.show_keys("edit-keymap") {
        // i18n: Keyboard help footer, {} opens the shortcut editor.
        footer.push(tr!("{} (key bindings)", editor));
    }
    let commands = b.keys("switcher");
    // Prefer a custom chord. In the default chat map prefer Ctrl+K over Space.
    let custom = keymap::user_keys(state, "switcher", overrides);
    let command = commands.iter().find(|key| custom.contains(key))
        .or_else(|| commands.iter().find(|key| key.starts_with("Ctrl+")))
        .or_else(|| commands.first());
    if let Some(key) = command {
        // i18n: Keyboard help footer, {} opens the command palette.
        footer.push(tr!("{} (commands)", keymap::display(key)));
    }
    // i18n: Keyboard help footer, either key closes this panel.
    footer.push(tr!("? or Esc closes"));

    // Keep additional custom chords, even when the action already has a row.
    let mut yours = Vec::new();
    for (action, label) in keymap::actions() {
        if !overrides.contains_key(action) {
            continue;
        }
        let mut mine = keymap::user_keys(state, action, overrides);
        mine.retain(|key| {
            let in_groups = b.shown.get(action).is_some_and(|shown| shown.contains(key));
            let in_footer = action == "switcher" && command == Some(key);
            !in_groups && !in_footer
        });
        if !mine.is_empty() {
            mine.truncate(2);
            let label = keymap::editor_label(action).unwrap_or(label);
            yours.push(Item { keys: display_keys(&mine), label });
            if yours.len() == YOURS {
                break;
            }
        }
    }
    if !yours.is_empty() {
        // i18n: Keys help (?), a group heading for additional shortcuts assigned by the user
        b.groups.push(Group { title: tr!("help group" => "Yours"), items: yours });
    }
    b.groups.retain(|g| !g.items.is_empty());
    let footer = footer.join(clarp_core::text::list_comma());
    Help { title, groups: b.groups, footer }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys as listed, read back as Ctrl (macOS shows Cmd).
    fn items(help: &Help) -> Vec<(String, String)> {
        help.groups.iter().flat_map(|g| g.items.iter().map(|i| (i.keys.replace("Cmd+", "Ctrl+"), i.label.clone()))).collect()
    }

    fn has(help: &Help, keys: &str, label: &str) -> bool {
        items(help).iter().any(|(k, l)| k == keys && l == label)
    }

    #[test]
    fn the_chat_the_explorer_and_a_card_each_get_their_own_short_list() {
        let none = Overrides::new();
        for (state, card) in [("pane", false), ("pane", true), ("sidebar", false)] {
            let help = help(state, card, &none);
            let count = items(&help).len();
            assert!((8..=17).contains(&count), "{state} card {card}: {count} keys {:?}", items(&help));
            assert!(help.groups.len() >= 2, "grouped");
        }
        let chat = help("pane", false, &none);
        assert_eq!(chat.title, "Keys in the chat");
        let explorer = help("sidebar", false, &none);
        assert_eq!(explorer.title, "Keys in the explorer");
        let card = help("pane", true, &none);
        assert!(has(&card, "O", "Open") && has(&card, "Esc", "Leave the cards"), "{:?}", items(&card));
        let classic = help("pane", false, &none);
        assert!(has(&classic, "F / Ctrl+L", "Open a link") && has(&classic, "Ctrl+T", "New tab"), "{:?}", items(&classic));
        assert!(has(&classic, "Ctrl+. / Ctrl+C", "Stop the agent"), "{:?}", items(&classic));
        assert!(!items(&classic).iter().any(|(k, l)| k.contains("Esc") && l.to_ascii_lowercase().contains("stop")), "{:?}", items(&classic));
        // Where an agent's jobs are, from the chat and the explorer.
        assert!(has(&classic, "Ctrl+Shift+F11", "Zen reading mode"));
        assert!(has(&chat, "Ctrl+Shift+F11", "Zen reading mode"));
        assert!(has(&classic, "Ctrl+Shift+P", "Jobs and helpers"), "{:?}", items(&classic));
        assert!(has(&help("sidebar", false, &none), "Shift+P / Ctrl+Shift+P", "Jobs and helpers"));
        assert!(has(&help("updates", false, &none), "Ctrl+Shift+P", "Jobs"));
        let settings = help("settings", false, &none);
        assert_eq!(settings.title, "Keys in Settings");
        assert!(has(&settings, "Esc", "Back"), "{:?}", items(&settings));
    }

    #[test]
    fn the_user_s_own_keys_show_double_presses_included() {
        let taken = keymap::take_over(&Overrides::new(), "next-agent", "main", "Ctrl+J").unwrap();
        let mine = keymap::add(&taken, "next-agent", "main", "Right Right").unwrap();
        let shown = help("pane", false, &mine);
        let yours = shown.groups.iter().find(|g| g.title == "Yours").expect("a group of the user's own");
        assert_eq!(yours.items, [Item { keys: keymap::display("Ctrl+J") + " / Right ×2", label: "Next agent".into() }]);
        // A rebound action shows the user's key first.
        let link = keymap::add(&Overrides::new(), "link-hints", "main", "Ctrl+Shift+L").unwrap();
        assert!(has(&help("pane", false, &link), "Ctrl+Shift+L / F", "Open a link"));
    }

    #[test]
    fn footer_only_names_reachable_shortcuts() {
        let mut map = Overrides::new();
        for action in ["switcher", "edit-keymap"] {
            for key in keymap::keys_in("pane", action, &map) {
                map = keymap::remove(&map, action, "pane", &key);
            }
        }
        assert_eq!(help("pane", false, &map).footer, "? or Esc closes");
        let remapped = keymap::add(&map, "switcher", "pane", "Alt+F8").unwrap();
        assert_eq!(help("pane", false, &remapped).footer, "Alt+F8 (commands), ? or Esc closes");
        let extra = keymap::add(&Overrides::new(), "switcher", "pane", "Alt+F8").unwrap();
        let footer = help("pane", false, &extra).footer;
        assert!(footer.contains("Alt+F8 (commands)"), "{footer}");
        let space = keymap::remove(&Overrides::new(), "switcher", "pane", "Ctrl+K");
        assert!(help("pane", false, &space).footer.contains("Space (commands)"));
    }

    #[test]
    fn custom_group_only_adds_unlisted_chords_and_distinguishes_playback() {
        let mut map = Overrides::new();
        for key in ["Alt+F6", "Alt+F7", "Alt+F8"] {
            map = keymap::add(&map, "stop-agent", "pane", key).unwrap();
        }
        map = keymap::add(&map, "artifact-stop", "pane", "Alt+F9 Alt+F9").unwrap();
        let shown = help("pane", false, &map);
        assert!(has(&shown, "Alt+F6 / Alt+F7", "Stop the agent"));
        assert!(has(&shown, "Alt+F8", "Stop agent"));
        assert!(has(&shown, "Alt+F9 ×2", "Stop audio playback"));
        let entries = items(&shown);
        for chord in ["Alt+F6", "Alt+F7", "Alt+F8", "Alt+F9 ×2"] {
            assert_eq!(entries.iter().filter(|(keys, _)| keys.contains(chord)).count(), 1, "{chord}");
        }
    }

    #[test]
    fn help_omits_a_default_reassigned_to_another_action() {
        let map = keymap::from_settings(&serde_json::json!({"mute": {"main": {"add": ["Ctrl+K"]}}}));
        let shown = help("pane", false, &map);
        assert!(shown.footer.contains("Space (commands)"));
        assert!(has(&shown, "Space", "Commands"));
        assert!(has(&shown, "Ctrl+K", "Mute"));
    }

    #[test]
    fn the_footer_says_where_everything_is() {
        let none = Overrides::new();
        // Read as Ctrl (macOS shows Cmd).
        let classic = help("sidebar", false, &none).footer.replace("Cmd+", "Ctrl+");
        assert!(classic.contains("Ctrl+K (commands)") && classic.contains("Esc closes"), "{classic}");
    }
}
