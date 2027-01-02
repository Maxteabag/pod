//! What a row of the command palette draws in front of its name, and which
//! commands need a line more than their name.

/// The commands whose name alone does not say what happens.
const EXPLAINED: &[&str] = &[
    "chat-view",
    "copy-brief",
    "fork-message",
    "keep-layout",
    "list-watch",
    "release-agent",
    "select-text",
    "send-queued",
    "show-work",
    "snooze-chat",
    "toggle-zen-reading",
];

pub fn explained(id: &str) -> bool {
    EXPLAINED.contains(&id)
}

/// The key of a command's icon, as the activity bar names them.
pub fn icon(id: &str) -> &'static str {
    match id {
        "edit-keymap" | "help-keys" => "switcher",
        "choose-font" | "reset-font" | "select-text" => "text",
        "theme-studio" => "settings",
        "new-workspace" => "plus",
        "next-workspace" | "next-agent" => "next",
        "previous-workspace" | "previous-agent" => "previous",
        "close-workspace" | "close-pane" | "dismiss-error" | "dismiss-layout-warning" => "close",
        "quick-new-agent" | "new-contact" => "agent",
        "rename-agent" => "edit",
        "new" => "new",
        "preview-versions" => "release",
        "agent-terminal" => "terminal",
        "split-right" | "split-down" | "toggle-split" | "balance" | "move-pane-left"
        | "move-pane-right" | "move-pane-up" | "move-pane-down" => "split",
        "zoom" | "toggle-zen-reading" => "fullscreen",
        "chat-zoom-in" | "ui-larger" => "plus",
        "chat-zoom-out" | "ui-smaller" => "minus",
        "chat-zoom-reset" | "ui-reset" => "restore",
        "send-queued" => "send",
        "toggle-queue" | "agent-processes" => "processes",
        "list-all" | "chats" => "chats",
        "list-unread" => "unread",
        "list-working" | "show-work" => "working",
        "list-needs-you" | "list-watch" | "next-attention" => "needs",
        "list-done" => "done",
        "list-snoozed"
        | "snooze-chat"
        | "snooze-chat-hour"
        | "snooze-chat-today"
        | "snooze-toggle"
        | "snooze-chat-morning" => "snoozed",
        "wake-chat" => "clock",
        "list-rooms" => "rooms",
        "list-archive" => "archive",
        "change-directory" => "explorer",
        "link-hints" | "open-in-browser" => "external",
        "jump-latest" => "latest",
        "retry-message" | "refresh" | "refresh-agents" => "refresh",
        "keep-layout" => "save",
        "recent-agents" | "saved-chats" => "recent",
        "find-in-chat" | "search-messages" => "search",
        "chat-view" => "compare",
        "fork-message" => "branch",
        "copy-brief" => "copy",
        "agent-profile" => "agent",
        "updates" => "updates",
        "artifacts-library" => "artifacts",
        "uploads" => "uploads",
        "calls" | "call-person" | "video-call-person" | "answer-call" | "end-call" | "mute-call" | "call-camera" | "delete-recording" => "calls",
        "oracle" => "oracle",
        "meetings" => "meetings",
        "intentions" => "intentions",
        "dashboards" => "dashboards",
        "organization" => "organization",
        "release-agent" => "unplug",
        "stop-agent" => "stop",
        "talk" => "recordings",
        _ => "settings",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogue::ENTRIES;

    #[test]
    fn explained_commands_exist_and_every_command_has_its_own_icon() {
        for id in EXPLAINED {
            assert!(ENTRIES.iter().any(|e| e.id == *id), "{id}");
        }
        for entry in ENTRIES
            .iter()
            .filter(|e| e.id != "settings" && e.id != "theme-studio")
        {
            assert_ne!(icon(entry.id), "settings", "{} needs an icon", entry.id);
        }
    }
}
