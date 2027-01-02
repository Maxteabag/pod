//! The page an app tells of, and who is told what it says. The one whose command it was gets the
//! page in the answer. What the Host keeps of a command has none of its words, for every agent of
//! the user's can read that later. Of a chat that a reader may not read, it is told only that.
use super::*;
use crate::bound_privacy::LeftOut;

/// In place of what is on the page of a chat that the reader may not read.
pub(super) const PRIVATE: &str = "private chat, not shown";

/// What a command that presses something says of it without a word of the page or of the user's.
const WORDLESS: &[&str] = &["surface", "on", "delta"];

/// What any command says of itself without a word of anybody's: which thing it is for.
const NAMES: &[&str] = &[
    "agent_id",
    "artifact_id",
    "backend",
    "connector_id",
    "dashboard_id",
    "end_time",
    "host_id",
    "id",
    "key",
    "message_id",
    "model",
    "option_id",
    "org_id",
    "pinned_dashboards",
    "route",
    "section",
    "session",
    "start_time",
    "surface",
    "tab",
    "tabs",
    "theme_id",
    "upload_id",
    "while_busy",
];

/// The `error` of a press on a page that the caller may not read. Every other one tells of the page.
pub(super) const PRIVATE_CHAT: &str = "private_chat";

/// What of a page is words. An app says them in an answer, never in its state.
const WORDS: &[&str] = &["about", "page", "question"];

/// It presses what is in front at that moment, whatever that is by then.
pub(super) fn is_press(action: &str) -> bool {
    action.starts_with("ui.")
}

/// A command as it is kept: what it did on which page and whether it worked, without what the page
/// says and without what was typed there.
pub(super) fn without_words(mut command: Value) -> Value {
    let presses = command["action"].as_str().is_some_and(is_press);
    if let Some(command) = command.as_object_mut() {
        command.shift_remove("withheld");
    }
    if let Some(result) = command.get_mut("result").and_then(Value::as_object_mut) {
        if presses {
            // An app's own words for what went wrong can name the row.
            result.clear();
        }
        for said in ["ui", "fits"] {
            result.shift_remove(said);
        }
    }
    if presses && let Some(params) = command.get_mut("params").and_then(Value::as_object_mut) {
        params.retain(|name, _| WORDLESS.contains(&name.as_str()));
    }
    command
}

/// A command that is kept, as this reader is told of it. What was written is for who wrote it and
/// for who may read the chat that it was for. Where the command does not name that one nobody can
/// say which it was: an app types in the chat that is in front by then. Of a parameter that the
/// Host does not know, it takes the text for something written.
///
/// Only what is told loses it. The row keeps it, by which a draft is known that the user sends.
pub(super) fn command_for(readers: &LeftOut, is_own: bool, command: Value) -> Value {
    let mut command = without_words(command);
    played_for(readers, &mut command);
    let action = command["action"].as_str().unwrap_or_default();
    // What goes to a person is between them and the user, whichever chats an agent may read.
    let reads_all = match action {
        "org.dm.send" => readers.is_the_owner(),
        _ => !readers.anything(),
    };
    if is_own || reads_all || is_press(action) {
        return command;
    }
    let chat = command["params"]["session"].as_str().map(str::trim);
    if matches!(action, "agent.prompt" | "recording.send")
        && chat.is_some_and(|chat| readers.reads(chat))
    {
        return command;
    }
    // Every state tells the settings too.
    let sets = match action {
        "setting.set" | "theme_studio.set_token" => "value",
        "setting.patch" => "patch",
        "preset.apply" => "settings",
        _ => "",
    };
    let mut is_told = true;
    let params = command.get_mut("params").and_then(Value::as_object_mut);
    for (name, said) in params.into_iter().flatten() {
        let has_text = said.is_string() || said.is_array() || said.is_object();
        if has_text && name != sets && !NAMES.contains(&name.as_str()) {
            *said = json!(PRIVATE);
            is_told = false;
        }
    }
    if !is_told {
        // An app's answer can repeat it.
        if command["result"].is_object() {
            command["result"] = json!({});
        }
        if command["error"].is_string() {
            command["error"] = json!(PRIVATE_CHAT);
        }
    }
    command
}

/// A state as it is kept. Every agent of the user's can read it, and so it has no words of a page,
/// whatever an app sends.
pub(super) fn state_without_words(state: &mut Value) {
    let surfaces = state.get_mut("ui").and_then(|ui| ui.get_mut("surfaces"));
    let surfaces = surfaces.and_then(Value::as_array_mut);
    for surface in surfaces.into_iter().flatten() {
        if let Some(surface) = surface.as_object_mut() {
            surface.retain(|name, _| !WORDS.contains(&name.as_str()));
        }
    }
}

/// The chat that an app has in front, or under what is in front, as its state says it.
pub(super) fn chat_in_front(state: &Value) -> Option<String> {
    let of_route = |route: &Value| {
        let chat = route.as_str()?.trim_start_matches('/');
        Some(chat.strip_prefix("chats/")?.to_owned())
    };
    let named = |chat: &Value| chat.as_str().map(str::to_owned);
    [
        named(&state["ui"]["active_chat"]),
        named(&state["active_chat"]),
        of_route(&state["ui"]["route"]),
        of_route(&state["active_route"]),
    ]
    .into_iter()
    .flatten()
    .map(|chat| chat.trim().to_owned())
    .find(|chat| !chat.is_empty())
}

/// The name of what plays can be of a chat, and no app says of which.
fn title_for(readers: &LeftOut, audio: Option<&mut Value>) {
    let title = audio.and_then(|audio| audio.get_mut("title"));
    if let Some(title) = title.filter(|title| readers.anything() && !title.is_null()) {
        *title = json!(PRIVATE);
    }
}

/// The answer to a command for what plays has what the state says of that.
fn played_for(readers: &LeftOut, command: &mut Value) {
    let action = command["action"].as_str().unwrap_or_default();
    if action.starts_with("audio.") {
        title_for(readers, command.get_mut("result"));
    }
}

/// What an app says of itself, as this reader is told of it. It has no words of a page; whose page
/// it is may not be said.
pub(super) fn state_for(readers: &LeftOut, state: &mut Value) {
    let in_front = chat_in_front(state);
    let reads = in_front.is_none_or(|chat| readers.reads(&chat));
    if let Some(ui) = state.get_mut("ui") {
        ui_for(readers, ui, reads, reads);
    }
}

/// The answer to a command, as the one who gave it is told of it. It has words, and so a list of
/// which the app does not say whose it is stays out: a list of chats stands beside an open one on
/// a wide screen, with what was last said in each.
pub(super) fn answer_for(readers: &LeftOut, command: &mut Value) {
    if !readers.anything() {
        return;
    }
    played_for(readers, command);
    let presses = command["action"].as_str().is_some_and(is_press);
    let aimed_at = command["params"]["surface"].as_str().map(str::to_owned);
    let result = command.get_mut("result").and_then(Value::as_object_mut);
    let reads = match result {
        Some(result) => {
            let ui = result.get_mut("ui").filter(|ui| ui.is_object());
            let reads = match ui {
                Some(ui) => {
                    let reads = reads_page(readers, ui, aimed_at.as_deref());
                    let in_front = ui["active_chat"].as_str().map(str::trim);
                    let in_front = in_front.is_some_and(|s| !s.is_empty() && readers.reads(s));
                    ui_for(readers, ui, in_front, false);
                    reads
                }
                None => !presses,
            };
            if !reads {
                // They name what is on the page, or say how near the caller's guess came.
                result.shift_remove("fits");
                result.shift_remove("message");
            }
            reads
        }
        None => !presses,
    };
    if !reads && presses && command["error"].is_string() {
        command["error"] = json!(PRIVATE_CHAT);
    }
}

/// Whether the caller may hear what came of its command on this page: by the list that it named,
/// or the front one where that is not there. An app that says it shows no page tells of none.
fn reads_page(readers: &LeftOut, ui: &Value, aimed_at: Option<&str>) -> bool {
    let Some(surfaces) = ui["surfaces"].as_array() else {
        return false;
    };
    let named = aimed_at.and_then(|id| surfaces.iter().find(|surface| surface["id"] == id));
    let surface = named.or(surfaces.first());
    surface.is_none_or(|surface| reads_surface(readers, surface, false))
}

/// An app says of each list whose chat it is of, with an empty name where it is of none.
/// `unsaid`: whether one that it says nothing of is shown.
fn reads_surface(readers: &LeftOut, surface: &Value, unsaid: bool) -> bool {
    match surface["session"].as_str().map(str::trim) {
        Some("") => true,
        Some(chat) => readers.reads(chat),
        None => unsaid,
    }
}

/// `in_front`: whether the reader may read the chat in front, whose draft it is. `unsaid`: see
/// [`reads_surface`].
fn ui_for(readers: &LeftOut, ui: &mut Value, in_front: bool, unsaid: bool) {
    if !readers.anything() || !ui.is_object() {
        return;
    }
    if !in_front && ui["composer_text"].as_str().is_some_and(|s| !s.is_empty()) {
        ui["composer_text"] = json!(PRIVATE);
    }
    if ui["search_query"].as_str().is_some_and(|s| !s.is_empty()) {
        ui["search_query"] = json!(PRIVATE);
    }
    title_for(readers, ui.get_mut("audio_playback"));
    let surfaces = ui.get_mut("surfaces").and_then(Value::as_array_mut);
    for surface in surfaces.into_iter().flatten() {
        // A sheet over the chat can show what was said in it.
        if !reads_surface(readers, surface, unsaid) {
            *surface = json!({
                "id": surface["id"], "session": surface["session"],
                "page": [PRIVATE], "rows": [PRIVATE]
            });
        }
    }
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
                "params": {"surface": "settings", "on": true}, "result": {},
            })
        );
        // A command that presses nothing keeps what it was given, and an app may answer nothing.
        let other = json!({"action": "nav.open", "params": {"route": "chats"}, "result": null});
        assert_eq!(without_words(other.clone()), other);
    }

    #[test]
    fn a_state_is_kept_without_what_the_page_says_and_names_the_chat_in_front() {
        let mut state = json!({"active_route": "/chats/ada", "ui": {"route": "chats", "surfaces": [
            {"id": "list", "rows": ["chat-ada"], "session": "ada", "page": ["Chats"],
             "about": {"chat-ada": {"value": "hello"}}, "question": {"title": "Sure?"}},
        ]}});
        state_without_words(&mut state);
        assert_eq!(
            state["ui"]["surfaces"],
            json!([{"id": "list", "rows": ["chat-ada"], "session": "ada"}])
        );
        assert_eq!(chat_in_front(&state).as_deref(), Some("ada"));
        state["ui"]["active_chat"] = json!("ben");
        assert_eq!(chat_in_front(&state).as_deref(), Some("ben"));
        assert_eq!(chat_in_front(&json!({"ui": {"route": "settings"}})), None);
        // An app may say nothing of its page, and what is no state is refused elsewhere.
        for bare in [json!({"ui": null}), json!({"a": 1}), json!([]), json!("a")] {
            let mut same = bare.clone();
            state_without_words(&mut same);
            assert_eq!(same, bare);
        }
    }
}
