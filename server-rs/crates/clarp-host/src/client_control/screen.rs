//! The page an app tells of, and who is told what it says. The one whose command it was gets the
//! page in the answer. What the Host keeps of a command has none of its words, for every agent of
//! the user's can read that later. Of a chat that a reader may not read, it is told only that.
use super::*;
use crate::bound_privacy::LeftOut;

/// In place of what is on the page of a chat that the reader may not read.
pub(super) const PRIVATE: &str = "private chat, not shown";

/// What a command that presses something says of it without a word of the page or of the user's.
const WORDLESS: &[&str] = &["surface", "on", "delta"];

/// A command as it is kept: what it did on which page and whether it worked, without what the page
/// says and without what was typed there.
pub(super) fn without_words(mut command: Value) -> Value {
    if let Some(result) = command.get_mut("result").and_then(Value::as_object_mut) {
        for said in ["ui", "fits"] {
            result.shift_remove(said);
        }
    }
    let presses = command["action"]
        .as_str()
        .is_some_and(|action| action.starts_with("ui."));
    if presses && let Some(params) = command.get_mut("params").and_then(Value::as_object_mut) {
        params.retain(|name, _| WORDLESS.contains(&name.as_str()));
    }
    command
}

/// What an app says of itself, as this reader is told of it.
pub(super) fn state_for(readers: &LeftOut, state: &mut Value) {
    if let Some(ui) = state.get_mut("ui") {
        ui_for(readers, ui);
    }
}

/// The answer to a command, as the one who gave it is told of it.
pub(super) fn answer_for(readers: &LeftOut, command: &mut Value) {
    let Some(result) = command.get_mut("result").and_then(Value::as_object_mut) else {
        return;
    };
    if result.get_mut("ui").is_some_and(|ui| ui_for(readers, ui)) {
        result.shift_remove("fits");
    }
}

/// Whether something was left out.
pub(super) fn ui_for(readers: &LeftOut, ui: &mut Value) -> bool {
    if !readers.anything() || !ui.is_object() {
        return false;
    }
    let withheld = |chat: &Value| {
        let chat = chat.as_str().map(str::trim).filter(|chat| !chat.is_empty());
        chat.is_some_and(|chat| !readers.reads(chat))
    };
    let in_front = withheld(&ui["active_chat"]);
    let mut left_out = false;
    if in_front && ui["composer_text"].as_str().is_some_and(|s| !s.is_empty()) {
        ui["composer_text"] = json!(PRIVATE);
        left_out = true;
    }
    let surfaces = ui.get_mut("surfaces").and_then(Value::as_array_mut);
    for surface in surfaces.into_iter().flatten() {
        // A sheet over the chat can show what was said in it. An app says whose chat that is.
        let chat = &surface["session"];
        if withheld(chat) || chat.is_null() && in_front {
            *surface = json!({
                "id": surface["id"], "session": chat, "page": [PRIVATE], "rows": [PRIVATE]
            });
            left_out = true;
        }
    }
    left_out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_says_what_was_pressed_where_and_nothing_of_the_page() {
        let kept = without_words(json!({
            "action": "ui.row_write", "status": "failed", "error": "ambiguous",
            "params": {"surface": "settings", "row": "Your name", "text": "Ada", "on": true},
            "result": {"ui": {"surfaces": []}, "fits": ["Your name", "Your name (2)"], "message": "m"},
        }));
        assert_eq!(
            kept,
            json!({
                "action": "ui.row_write", "status": "failed", "error": "ambiguous",
                "params": {"surface": "settings", "on": true}, "result": {"message": "m"},
            })
        );
        // A command that presses nothing keeps what it was given, and an app may answer nothing.
        let other = json!({"action": "nav.open", "params": {"route": "chats"}, "result": null});
        assert_eq!(without_words(other.clone()), other);
    }
}
